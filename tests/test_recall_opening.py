"""The opening a session missed (`recall_opening`): a SessionStart hook that
got no answer in its time is made up for at the session's first prompt."""

from __future__ import annotations

import asyncio
import json
import sqlite3
import threading
import time
from dataclasses import replace
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import pytest

from bench.surface_use import is_surface_show
from bettermemory import brief_text as bt
from bettermemory import events, recall
from bettermemory.config import BehaviorConfig
from bettermemory.recall import HookResult, RecallState
from bettermemory.recall_opening import prompt_hook, subagent_rules

from .test_recall_brief import _World

from .test_daemon import _auth, running_app

RULE = "Run the tests with make check before pushing."
SESSION = "sess_missed"
KEY = ("claude-code", SESSION)


@pytest.fixture
def world(tmp_path: Path) -> _World:
    made = _World(tmp_path)
    made.standing(made.fresh(RULE))
    return made


def _prompt(world: _World, text: str = "now ship it", **kw: Any) -> HookResult:
    given: dict[str, Any] = {
        "prompt": text,
        "session_id": SESSION,
        "harness": None,
        "prompt_id": None,
        "transcript_path": None,
        "cwd": world.repo,
        "config": world.config,
        "store": world.store,
        "state": world.state,
        "posted": None,
    }
    return prompt_hook(**{**given, **kw})


def _start(world: _World, source: str = "startup") -> HookResult:
    return recall.session_brief(
        session_id=SESSION,
        source=source,
        cwd=world.repo,
        config=world.config,
        store=world.store,
        state=world.state,
    )


def _kinds(world: _World) -> list[str]:
    return [
        e["kind"]
        for e in world.store.iter_events()
        if e["kind"] in ("session_brief", "prompt_recall", "segment_opened")
    ]


def test_the_first_prompt_gives_the_opening_the_session_missed(world: _World) -> None:
    first = _prompt(world)
    assert first.stdout.startswith(bt.HEADER) and f"- {RULE}" in first.stdout
    assert first.surface == "prompt_recall" and first.chars == len(first.stdout)
    assert _kinds(world) == ["session_brief"]
    assert _prompt(world, "write the release notes").stdout == ""
    # Nor after a restart: the brief left its row.
    assert _prompt(world, state=RecallState()).stdout == ""


def test_a_folder_nothing_can_be_read_in_is_told_and_logged_once(world: _World) -> None:
    gone = world.repo.parent / "gone"
    first = _prompt(world, cwd=gone)
    assert first.surface == "prompt_recall" and first.ids == ()
    assert first.stdout.count("nothing from any project is shown here") == 1
    rows = world.store.membership_log(["resolution_indeterminate"])
    assert len(list(rows)) == 1


def test_a_session_that_had_its_opening_gets_no_second_one(world: _World) -> None:
    assert RULE in _start(world).stdout
    assert _prompt(world).stdout == ""
    assert _prompt(world, state=RecallState()).stdout == ""
    assert _kinds(world) == ["session_brief"]


@pytest.mark.parametrize("source", ["resume", "compact", "clear"])
def test_an_opening_that_showed_nothing_was_an_opening(
    tmp_path: Path, source: str
) -> None:
    """There is no rule yet, so none of these prints one, and the first
    prompt after it does not give the opening either."""
    world = _World(tmp_path)
    assert _start(world, source).stdout == ""
    world.standing(world.fresh(RULE))
    assert _prompt(world).stdout == ""
    assert _prompt(world, state=RecallState()).stdout == ""


def test_the_brief_leads_the_prompts_own_pointers(world: _World) -> None:
    """The recall points at nothing the brief above it shows."""
    said = _prompt(world, "how do we run the tests before pushing")
    assert said.stdout.count(RULE) == 1


def test_a_failed_opening_costs_the_prompt_nothing_and_is_tried_again(
    world: _World, monkeypatch: pytest.MonkeyPatch
) -> None:
    real = recall.session_brief

    def busy(**_kw: Any) -> HookResult:
        raise sqlite3.OperationalError("database is locked")

    monkeypatch.setattr(recall, "session_brief", busy)
    assert _prompt(world).stdout == ""
    monkeypatch.setattr(recall, "session_brief", real)
    assert RULE in _prompt(world).stdout


def test_with_the_brief_off_no_prompt_prints_one(world: _World) -> None:
    config = world.config.__class__(
        storage=world.config.storage, behavior=BehaviorConfig(session_brief=False)
    )
    assert _prompt(world, config=config).stdout == ""


def test_a_brief_that_comes_too_late_is_not_noted_as_shown(
    world: _World, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Its client gave the hook up, so the text reached nobody."""
    real = recall._select_brief

    def slow(*args: Any, **kw: Any) -> Any:
        monkeypatch.setattr(events, "deadline", lambda: time.monotonic() - 1)
        return real(*args, **kw)

    monkeypatch.setattr(recall, "_select_brief", slow)
    held = events.deadline
    with pytest.raises(events.TooLate, match="so the brief was not shown"):
        _start(world)
    monkeypatch.setattr(events, "deadline", held)
    monkeypatch.setattr(recall, "_select_brief", real)
    assert _kinds(world) == []
    assert RULE in _prompt(world).stdout


async def test_a_brief_whose_wait_for_a_worker_took_its_time_is_not_shown(
    world: _World, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The hook's time runs from its arrival at the daemon, not from the
    moment a worker is free."""
    from bettermemory import _daemon_client, daemon

    waited = daemon._Workers.run

    async def queued(self: Any, body: Any) -> Any:
        time.sleep(0.3)
        return await waited(self, body)

    where = {"cwd": str(world.repo), "session_id": SESSION}
    async with running_app(world.config, world.store) as client:
        with monkeypatch.context() as patched:
            patched.setattr(_daemon_client, "hook_budget_seconds", lambda _event: 0.2)
            patched.setattr(daemon._Workers, "run", queued)
            late = await client.post(
                "/api/v1/hook/session-start", json=where, headers=_auth()
            )
        first = await client.post(
            "/api/v1/hook/prompt", json={**where, "prompt": "ship it"}, headers=_auth()
        )
    assert late.status_code == 500 and "so the brief was not shown" in late.text
    assert RULE in first.json()["stdout"]


@pytest.mark.parametrize(("turn", "together"), [(30.0, 1), (0.01, 4)])
async def test_openings_are_made_one_at_a_time(
    world: _World, monkeypatch: pytest.MonkeyPatch, turn: float, together: int
) -> None:
    """Side by side they take ten times as long (`RecallState.one_start`).
    One that hangs holds the others up for a moment only."""
    from bettermemory import recall_state

    at_once: list[int] = []
    running = 0
    lock = threading.Lock()

    def brief(**_kw: Any) -> HookResult:
        nonlocal running
        with lock:
            running += 1
            at_once.append(running)
        time.sleep(0.1 if together == 1 else 1.0)
        with lock:
            running -= 1
        return HookResult.empty("session_brief")

    monkeypatch.setattr(recall_state, "START_TURN_SECONDS", turn)
    monkeypatch.setattr(recall, "session_brief", brief)
    async with running_app(world.config, world.store) as client:
        replies = await asyncio.gather(
            *(
                client.post(
                    "/api/v1/hook/session-start",
                    json={"cwd": str(world.repo), "session_id": f"s{n}"},
                    headers=_auth(),
                )
                for n in range(4)
            )
        )
    assert [reply.status_code for reply in replies] == [200] * 4
    assert max(at_once) == together


def test_a_turn_is_counted_from_when_the_opening_ahead_began(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Openings that each take less than a turn go one after another however
    many there are: on a store of 15,000 memories the last of four gave up
    waiting for the three ahead of it and read beside them. One that hangs is
    waited for once, not once more by each that comes later."""
    from bettermemory import recall_state

    monkeypatch.setattr(recall_state, "START_TURN_SECONDS", 1.0)
    state = recall_state.RecallState()
    running = 0
    at_once: list[int] = []

    def opening(seconds: float) -> None:
        nonlocal running
        with state.one_start():
            running += 1
            at_once.append(running)
            time.sleep(seconds)
            running -= 1

    def together(*seconds: float) -> list[threading.Thread]:
        threads = [threading.Thread(target=opening, args=(s,)) for s in seconds]
        for thread in threads:
            thread.start()
        return threads

    for thread in together(*[0.4] * 5):
        thread.join()
    assert at_once == [1] * 5

    hung = threading.Event()

    def hangs() -> None:
        with state.one_start():
            hung.wait(30)

    holder = threading.Thread(target=hangs)
    holder.start()
    try:
        for thread in together(0.0):
            thread.join()
        begun = time.monotonic()
        for thread in together(0.0):
            thread.join()
        assert time.monotonic() - begun < 0.8
    finally:
        hung.set()
        holder.join()


async def test_sessions_that_open_together_read_the_store_once(
    world: _World, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Twenty-four at once on a store of 15,000 memories took longer than the
    hook's time, each reading the same rules again. Those that asked before a
    read began are answered by it, each with its own row in the log."""
    reads: list[Any] = []
    ready = threading.Event()
    real = recall._select_brief

    def slow(*args: Any, **kw: Any) -> Any:
        reads.append(kw["now"])
        assert ready.wait(30)
        return real(*args, **kw)

    monkeypatch.setattr(recall, "_select_brief", slow)
    async with running_app(world.config, world.store) as client:
        starts = [
            asyncio.create_task(
                client.post(
                    "/api/v1/hook/session-start",
                    json={"cwd": str(world.repo), "session_id": f"s{n}"},
                    headers=_auth(),
                )
            )
            for n in range(12)
        ]
        while not reads:
            await asyncio.sleep(0.01)
        await asyncio.sleep(0.5)
        ready.set()
        replies = [await start for start in starts]
    said = {reply.json()["stdout"] for reply in replies}
    assert len(said) == 1 and RULE in said.pop()
    # The first read, and one for all that asked while it ran.
    assert len(reads) <= 2
    assert _kinds(world) == ["session_brief"] * 12


def test_an_opening_shares_no_read_that_began_before_it() -> None:
    """What was saved between the read and the opening would be missing."""
    state = RecallState()
    reads: list[str] = []

    def read(name: str, answer: str) -> str:
        def fresh() -> str:
            reads.append(answer)
            return answer

        return state.read_together(name, fresh)

    before = time.monotonic()
    with state.one_start(before):
        assert read("app", "first") == "first"
        after = time.monotonic()
        with state.one_start(before):
            assert read("app", "second") == "first"
            assert read("lib", "other") == "other"
        with state.one_start(after):
            assert read("app", "third") == "third"
    with state.one_start(before):
        assert read("app", "fourth") == "fourth"
    assert read("app", "outside") == "outside"
    assert reads == ["first", "other", "third", "fourth", "outside"]


# ---------------------------------------------------------------------------
# A subagent's opening
# ---------------------------------------------------------------------------

AGENT = "agent-a1b2c3"


def _subagent(world: _World, **kw: Any) -> HookResult:
    given: dict[str, Any] = {
        "session_id": SESSION,
        "agent_id": AGENT,
        "agent_type": "general-purpose",
        "harness": None,
        "transcript_path": None,
        "cwd": world.repo,
        "config": world.config,
        "store": world.store,
        "state": world.state,
        "posted": None,
    }
    return subagent_rules(**{**given, **kw})


def test_a_subagent_starts_with_the_rules_and_nothing_else(world: _World) -> None:
    world.fresh("the deploy window is tuesday mornings for this project")
    _start(world)
    now = datetime.now(timezone.utc)
    before = world.state.segment(world.store, KEY, now=now)

    given = _subagent(world)

    assert given.stdout.splitlines() == [
        bt.HEADER,
        bt.RULES_LABEL,
        f"- {RULE}",
    ]
    row = world.briefs()[-1]
    assert (row["source"], row["agent_id"]) == ("subagent", AGENT)
    assert row["agent_type"] == "general-purpose"
    assert row["ids"] == list(given.ids) == row["standing"]
    # The session's own segment has seen nothing of it, held or rebuilt.
    assert world.state.segment(world.store, KEY, now=now) == before
    rebuilt = RecallState().segment(world.store, KEY, now=now)
    assert (rebuilt.shown, rebuilt.shown_by) == (before.shown, before.shown_by)


def test_a_subagents_start_reads_no_search_pool(
    world: _World, monkeypatch: pytest.MonkeyPatch
) -> None:
    given = _subagent(world).stdout
    assert RULE in given

    def read(*_args: Any, **_kw: Any) -> Any:
        raise AssertionError("a pool was read for the rules alone")

    monkeypatch.setattr("bettermemory.handlers.search.resolve_search_pool", read)
    assert _subagent(world, agent_id="agent-other", state=RecallState()).stdout == given


def test_a_subagent_started_again_is_given_the_rules_and_leaves_no_new_row(
    world: _World,
) -> None:
    first = _subagent(world)
    assert _subagent(world).stdout == first.stdout
    assert len(world.briefs()) == 1
    world.standing(world.fresh("the release train leaves on fridays"))
    assert "release train" in _subagent(world).stdout
    assert len(world.briefs()) == 2
    assert _subagent(world, agent_id="agent-other").stdout
    assert len(world.briefs()) == 3


def test_a_subagent_is_given_nothing_where_there_is_nothing_to_give(
    tmp_path: Path, world: _World
) -> None:
    plain = tmp_path / "plain"
    plain.mkdir()
    off = replace(world.config, behavior=BehaviorConfig(session_brief=False))
    for given in (
        _subagent(world, agent_id=None),
        _subagent(world, session_id=None),
        _subagent(world, config=off),
        _subagent(world, cwd=plain),
        _subagent(world, cwd=tmp_path / "gone"),
    ):
        assert (given.stdout, given.ids) == ("", ())
    assert world.briefs() == []


def test_the_counters_leave_a_subagents_rules_out(world: _World) -> None:
    _start(world)
    shown = [is_surface_show(e) for e in world.briefs()]
    _subagent(world)
    assert [is_surface_show(e) for e in world.briefs()] == [*shown, False]


async def test_the_hook_answers_a_subagent_in_the_json_claude_code_reads(
    world: _World,
) -> None:
    """Of plain text Claude Code takes nothing at this event."""
    payload = {
        "session_id": SESSION,
        "agent_id": AGENT,
        "agent_type": "Explore",
        "cwd": str(world.repo),
        "hook_event_name": "SubagentStart",
    }
    async with running_app(world.config, world.store) as client:
        reply = await client.post(
            "/api/v1/hook/session-start", json=payload, headers=_auth()
        )
        session = {k: v for k, v in payload.items() if not k.startswith("agent")}
        started = await client.post(
            "/api/v1/hook/session-start",
            json={**session, "hook_event_name": "SessionStart"},
            headers=_auth(),
        )
    said = json.loads(reply.json()["hook_output"])["hookSpecificOutput"]
    assert said["hookEventName"] == "SubagentStart"
    assert RULE in said["additionalContext"]
    assert "hook_output" not in started.json()
    assert RULE in started.json()["stdout"]
