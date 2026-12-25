"""`turn_audited` carries `settled_count` (ENG-108).

The Stop's audit row says how many memories the audit of its turn
settled as used: the retrievals `hook._emit_hook_attributions` settled
plus the shown pointers `recall_settle.settle_shown` settled, one `use` row
each. The Stop records the row after its settlements, so the count is
theirs, and before the walk over the session's interrupted turns, whose
own rows carry zero (their pointers stay pending).
"""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import hook as hook_module
from bettermemory.audit import no_owner_prompt_report, turn_audited_fields
from bettermemory.events import Recorder
from bettermemory.recall import RecallState

from . import _transcript_rows as tr
from .test_recall_prompt import BODY, QUERY, PromptWorld, config
from .test_recall_settlement import (
    SESSION,
    _audited,
    _brief,
    _interrupted,
    _rows,
    _stop,
)


@pytest.fixture
def world(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> PromptWorld:
    world = PromptWorld(tmp_path)
    monkeypatch.setattr(
        "bettermemory.origin.capture_caller", lambda *a, **k: world.caller
    )
    return world


def _stop_with(
    world: PromptWorld, state: RecallState, reply: str | None, **kw: Any
) -> dict[str, Any]:
    return hook_module.run_audit(
        user_message=kw.pop("user_message", QUERY),
        assistant_response=reply,
        session_id=SESSION,
        config=kw.pop("config", world.config),
        store=world.store,
        state=state,
        **kw,
    )


@pytest.mark.parametrize("telemetry", [True, False], ids=["on", "off"])
def test_the_stop_counts_the_pointers_its_reply_used(
    world: PromptWorld, telemetry: bool
) -> None:
    cfg = config(world.store_dir, telemetry=telemetry)
    world.config = cfg
    used = world.write()
    world.write("the on-call rota rotates every friday for the payments team")
    state = RecallState()
    _brief(world, state)
    _stop_with(world, state, f"The answer: {BODY}.", config=cfg)
    [audited] = _rows(world, "turn_audited")
    settled = [e for e in _rows(world, "use") if e.get("outcome") == "applied"]
    assert [e["ids"] for e in settled] == [[used.id]]
    assert audited["settled_count"] == 1
    # The row lands after the settlements it counts.
    kinds = [e["kind"] for e in world.store.iter_events()]
    assert kinds.index("turn_audited") > max(
        i for i, kind in enumerate(kinds) if kind == "use"
    )


def test_the_stop_counts_the_retrievals_it_settled(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """Two retrievals pending: the reply quotes one (attributed) and the
    other settles by the auto fallback; both are the turn's settlements."""
    from bettermemory.hook import main as hook_main
    from bettermemory.store import Store

    from .test_hook import _events, _seed_search_event, _write_transcript

    mem_dir = tmp_path / "mem"
    mem_dir.mkdir()
    monkeypatch.setenv("BETTERMEMORY_DIR", str(mem_dir))
    store = Store(mem_dir)
    quoted = store.write(
        content="The kubernetes ingress is on the staging cluster only for now.",
        scopes=["infrastructure"],
    )
    other = store.write(
        content="The payments team rotates its on-call rota every friday.",
        scopes=["infrastructure"],
    )
    _seed_search_event(mem_dir, session_id="sess-two", returned=[quoted.id, other.id])
    transcript = tmp_path / "t.jsonl"
    _write_transcript(
        transcript,
        {"type": "user", "message": {"content": "where is the ingress?"}},
        {
            "type": "assistant",
            "message": {
                "content": [
                    {
                        "type": "text",
                        "text": "The kubernetes ingress is on the staging "
                        "cluster only for now.",
                    }
                ]
            },
        },
    )
    assert (
        hook_main(
            [
                "--transcript-path",
                str(transcript),
                "--session-id",
                "sess-two",
                "--quiet",
            ]
        )
        == 0
    )
    events = _events(mem_dir)
    uses = [e for e in events if e["kind"] == "use"]
    assert sorted(e["attribution"] for e in uses) == ["auto", "hook"]
    [audited] = [e for e in events if e["kind"] == "turn_audited"]
    assert audited["settled_count"] == 2


def test_a_stop_that_settled_nothing_counts_zero(world: PromptWorld) -> None:
    world.write()
    state = RecallState()
    _brief(world, state)
    _stop_with(world, state, None)
    _stop_with(world, state, "Nothing of the kind.", user_message="ok thanks")
    _stop_with(world, state, f"The answer: {BODY}.", user_message=None)
    assert [row["settled_count"] for row in _rows(world, "turn_audited")] == [0, 0, 0]


COMMAND = (
    "<command-message>deploy</command-message>\n<command-name>/deploy</command-name>\n"
    "<command-args>to staging please</command-args>"
)


@pytest.mark.parametrize(
    ("row", "count"),
    [
        (tr.user(COMMAND, "p1"), 1),
        (tr.user(COMMAND, "p1", turnOrigin="human"), 1),
        # Not the owner's turn: nobody typed it.
        (tr.user(COMMAND, "p1", turnOrigin="sdk"), 0),
        (tr.user(COMMAND, "p1", isMeta=True), 0),
        (tr.user("<task-notification>done</task-notification>", "p1"), 0),
    ],
)
def test_what_a_slash_command_used_is_counted(
    world: PromptWorld, tmp_path: Path, row: dict[str, Any], count: int
) -> None:
    """The prompt hook takes "/deploy to staging please" for the owner's words
    and shows a pointer; the transcript holds the harness's text of it. A
    memory used every day through a command lapsed as one never used."""
    used = world.write()
    state = RecallState()
    _brief(world, state)
    transcript = tr.write(
        tmp_path / "t.jsonl",
        row,
        tr.user("Deploy the project.", "p1", isMeta=True),
        tr.assistant(f"The answer: {BODY}."),
    )
    report = hook_module.audit_transcript(
        transcript_path=transcript,
        session_id=SESSION,
        config=world.config,
        store=world.store,
        state=state,
        prompt_id="p1",
    )
    assert report is not None and report["no_signal_reason"] == "no_owner_prompt"
    assert [e["ids"] for e in _rows(world, "use")] == [[used.id]] * count
    [audited] = _rows(world, "turn_audited")
    assert audited["settled_count"] == count


def test_a_repeat_stop_does_not_count_a_pointer_twice(world: PromptWorld) -> None:
    world.write()
    state = RecallState()
    _brief(world, state)
    _stop_with(world, state, f"The answer: {BODY}.")
    _stop_with(world, state, f"The answer again: {BODY}.")
    rows = _rows(world, "turn_audited")
    assert [row["settled_count"] for row in rows] == [1, 0]
    assert rows[1].get("repeat") is True


def test_an_interrupted_turns_row_counts_zero(
    world: PromptWorld, tmp_path: Path
) -> None:
    world.write()
    transcript = _interrupted(
        tmp_path / "t.jsonl", at=datetime.now(timezone.utc) - timedelta(minutes=10)
    )
    assert _stop(world, transcript, "p2") is not None
    audited = _audited(world)
    assert audited["p1"]["reply_source"] == "interrupted"
    assert audited["p1"]["settled_count"] == 0
    assert audited["p2"]["settled_count"] == 0


@pytest.mark.parametrize("bad", [-1, True, 1.5, "1"])
def test_the_builder_takes_a_count_or_nothing(bad: Any) -> None:
    report = no_owner_prompt_report(
        session_id="s", now=datetime.now(timezone.utc), lookback_seconds=0
    )
    kwargs: dict[str, Any] = {
        "session_id": "s",
        "probe_mode": "hybrid",
        "assistant_present": False,
        "triggered_from": "stop_hook",
    }
    assert "settled_count" not in turn_audited_fields(report, **kwargs)
    assert turn_audited_fields(report, settled_count=3, **kwargs)["settled_count"] == 3
    with pytest.raises(ValueError, match="settled_count"):
        turn_audited_fields(report, settled_count=bad, **kwargs)


def _found(world: PromptWorld, memory_id: str) -> None:
    """The `search` row of a retrieval in this conversation."""
    Recorder(store=world.store, session_id=SESSION, enabled=True).record(
        "search", returned=[memory_id]
    )


def _uses(world: PromptWorld) -> list[tuple[bool, list[str]]]:
    return [(e["auto"], e["ids"]) for e in _rows(world, "use") if "auto" in e]


@pytest.mark.parametrize("shown", [True, False], ids=["shown", "found"])
def test_what_one_turn_found_and_the_next_one_used_counts(
    world: PromptWorld, shown: bool
) -> None:
    """The first reply quotes nothing, so the server settles the hit by
    itself; that says nothing against the reply that uses it."""
    used = world.write()
    state = RecallState()
    if shown:
        _brief(world, state)
    _found(world, used.id)
    _stop_with(world, state, "Let me look at the code first.")
    assert _uses(world) == [(True, [used.id])]
    assert used.id not in world.store.renewed_at([used.id])
    _stop_with(world, state, "Still nothing to say.", user_message="go on")
    assert _uses(world) == [(True, [used.id])]
    _stop_with(world, state, f"The answer: {BODY}.", user_message="and then?")
    assert _uses(world) == [(True, [used.id]), (False, [used.id])]
    assert used.id in world.store.renewed_at([used.id])
    _stop_with(world, state, f"Again: {BODY}.", user_message="say it again")
    assert len(_uses(world)) == 2
    assert [e["settled_count"] for e in _rows(world, "turn_audited")] == [1, 0, 1, 0]


@pytest.mark.parametrize(("minutes", "counts"), [(15, True), (61, False)])
def test_a_long_turn_settles_what_its_start_found(
    world: PromptWorld, monkeypatch: pytest.MonkeyPatch, minutes: int, counts: bool
) -> None:
    used = world.write()
    then = datetime.now(timezone.utc) - timedelta(minutes=minutes)
    with monkeypatch.context() as patched:
        stamp = then.isoformat().replace("+00:00", "Z")
        patched.setattr("bettermemory.log._utcnow_iso", lambda: stamp)
        _found(world, used.id)
    _stop_with(world, RecallState(), f"The answer: {BODY}.")
    assert _uses(world) == ([(False, [used.id])] if counts else [])
