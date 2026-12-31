"""`bench/surface_use.py`: of the memories a session's start and the prompt
recall showed, the share the conversation then used."""

from __future__ import annotations

import json
import sqlite3
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory.store import STORE_FILENAME

_BENCH = Path(__file__).resolve().parents[1] / "bench"
if str(_BENCH) not in sys.path:
    sys.path.insert(0, str(_BENCH))

import surface_use  # type: ignore[import-not-found]  # noqa: E402

NOW = datetime(2026, 10, 11, 12, 0, tzinfo=timezone.utc)

MEM_A = "01JAAAAAAAAAAAAAAAAAAAAAA1"
MEM_B = "01JAAAAAAAAAAAAAAAAAAAAAA2"
MEM_C = "01JAAAAAAAAAAAAAAAAAAAAAA3"
CONV = "transcript-1"
SERVER = "sess_0123456789abcdef"
WORKTREE = "/w/foo"


def _ts(days_ago: float, minutes: int = 0) -> str:
    return (NOW - timedelta(days=days_ago) + timedelta(minutes=minutes)).isoformat()


def _brief(
    ts: str,
    ids: list[str],
    *,
    session: str = CONV,
    segment: int = 0,
    event_id: str = "01JDDDDDDDDDDDDDDDDDDDDDD1",
) -> dict[str, Any]:
    return {
        "ts": ts,
        "session": session,
        "kind": "session_brief",
        "event_id": event_id,
        "session_id": session,
        "harness": "claude-code",
        "source": "startup" if segment == 0 else "compact",
        "segment": segment,
        "ids": ids,
        "chars": 300,
        "rows_examined": 9,
        "unresolved": 0,
        "rule": "rs-v1",
        "triggered_from": "session_hook",
        "worktree_root": WORKTREE,
    }


def _recall(
    ts: str,
    ids: list[str],
    *,
    session: str = CONV,
    segment: int = 0,
    suppressed: list[dict[str, str]] | None = None,
    event_id: str = "01JDDDDDDDDDDDDDDDDDDDDDD2",
) -> dict[str, Any]:
    return {
        "ts": ts,
        "session": session,
        "kind": "prompt_recall",
        "event_id": event_id,
        "session_id": session,
        "top_hits": [{"id": i, "relevance": "high"} for i in ids],
        "probe_mode": "hybrid",
        "injected_chars": 400,
        "chars": 400,
        "triggered_from": "prompt_hook",
        "delivered_reason": "project",
        "shown_ids": ids,
        "suppressed_ids": suppressed or [],
        "rule": "rs-v1",
        "segment": segment,
        "harness": "claude-code",
        "worktree_root": WORKTREE,
    }


def _settle(ts: str, memory_id: str, surface: str, shown: str) -> dict[str, Any]:
    return {
        "ts": ts,
        "session": CONV,
        "kind": "use",
        "ids": [memory_id],
        "outcome": "applied",
        "auto": False,
        "attribution": "hook",
        "claim_excerpts": ["a sentence from the body"],
        "surface": surface,
        "shown_event_id": shown,
        "segment": 0,
        "harness": "claude-code",
        "triggered_from": "stop_hook",
        "worktree_root": WORKTREE,
    }


def _tool(
    kind: str,
    ts: str,
    *,
    session: str = SERVER,
    stamp: str | None = CONV,
    worktree: str | None = WORKTREE,
    **fields: Any,
) -> dict[str, Any]:
    row: dict[str, Any] = {"ts": ts, "session": session, "kind": kind, **fields}
    if stamp is not None:
        row["harness_session"] = stamp
    if worktree is not None:
        row["worktree_root"] = worktree
    return row


def _surfaces(events: list[dict[str, Any]], **kw: Any) -> dict[str, Any]:
    return surface_use.measure(events, start=kw.get("start"), end=kw.get("end"))


def test_the_old_one_hit_recall_is_not_a_show() -> None:
    row = _recall(_ts(1), [MEM_A])
    del row["rule"]
    assert _surfaces([row])["recall"]["shows"] == 0


def test_opens_and_uses_after_a_show() -> None:
    events = [
        _brief(_ts(1), [MEM_A, MEM_B]),
        _tool("show", _ts(1, 2), id=MEM_A),
        _settle(_ts(1, 3), MEM_B, "brief", "01JDDDDDDDDDDDDDDDDDDDDDD1"),
        _recall(
            _ts(1, 10),
            [MEM_C, MEM_A],
        ),
        _tool(
            "use",
            _ts(1, 11),
            ids=[MEM_C],
            outcome="ignored",
            auto=False,
            attribution="model",
        ),
        # The auto fallback and an excerpt-less apply are not uses.
        _tool(
            "use",
            _ts(1, 12),
            ids=[MEM_A],
            outcome="applied",
            auto=True,
            attribution="auto",
        ),
        _tool(
            "use",
            _ts(1, 13),
            ids=[MEM_A],
            outcome="applied",
            auto=False,
            attribution="model",
            claim_excerpts=[None],
        ),
    ]
    surfaces = _surfaces(events)
    assert surfaces["brief"] == {
        "shows": 1,
        "shown": 2,
        "opened": 1,
        "used": 1,
        "used_share": 0.5,
    }
    # MEM_A's open came before the recall showed it: not after this show.
    assert surfaces["recall"] == {
        "shows": 1,
        "shown": 2,
        "opened": 0,
        "used": 0,
        "used_share": 0.0,
    }


def test_an_open_counts_for_the_latest_show_of_the_id_only() -> None:
    """A show's follow-ups end at the id's next show in the conversation,
    by either surface."""
    # A compact re-shows the brief's id in a new segment.
    compact = [
        _brief(_ts(1), [MEM_A], event_id="e1"),
        _brief(_ts(1, 30), [MEM_A], segment=1, event_id="e2"),
        _tool("show", _ts(1, 31), id=MEM_A),
    ]
    brief = _surfaces(compact)["brief"]
    assert (brief["shown"], brief["opened"]) == (2, 1)
    # A recall shows the id the brief showed.
    both = [
        _brief(_ts(1), [MEM_A], event_id="e1"),
        _recall(_ts(1, 30), [MEM_A], segment=1, event_id="e2"),
        _tool("show", _ts(1, 31), id=MEM_A),
    ]
    surfaces = _surfaces(both)
    assert (surfaces["brief"]["opened"], surfaces["recall"]["opened"]) == (0, 1)
    # An open before the re-show still counts for the first show, and a
    # re-show in another conversation does not bound it.
    early = [
        _brief(_ts(1), [MEM_A], event_id="e1"),
        _tool("show", _ts(1, 5), id=MEM_A),
        _brief(_ts(1, 30), [MEM_A], session="transcript-2", event_id="e2"),
        _brief(_ts(1, 40), [MEM_A], segment=1, event_id="e3"),
    ]
    brief = _surfaces(early)["brief"]
    assert (brief["shown"], brief["opened"]) == (3, 1)


def test_a_brief_row_without_ids_is_not_a_show() -> None:
    """A resume whose brief omitted every candidate its segment had shown
    leaves a `session_brief` row with no ids (`omitted` names them): not
    a show, so an open after
    it counts for the brief that showed the id. It is a hook row all the
    same, so the worktree bridge still anchors on it."""
    quiet = {
        **_brief(_ts(1, 30), [], event_id="01JDDDDDDDDDDDDDDDDDDDDDD4"),
        "source": "resume",
        "chars": 0,
        "omitted": [MEM_A],
    }
    assert (
        not surface_use.is_surface_show(quiet) and surface_use.surface_of(quiet) is None
    )
    events = [
        _brief(_ts(1), [MEM_A]),
        # Another window's Stop in the worktree, then the quiet resume: an
        # unstamped open after it bridges to the resumed conversation.
        {
            "ts": _ts(1, 20),
            "session": "transcript-2",
            "kind": "turn_audited",
            "verdict": "ok",
            "triggered_from": "stop_hook",
            "worktree_root": WORKTREE,
        },
        quiet,
        _tool("show", _ts(1, 40), session="sess_bridge", stamp=None, id=MEM_A),
    ]
    brief = _surfaces(events)["brief"]
    assert (brief["shows"], brief["shown"], brief["opened"]) == (1, 1, 1)


def test_an_unstamped_row_joins_by_the_worktree_bridge() -> None:
    """With no harness stamp, a tool row joins the conversation whose hook
    row was the latest in its worktree before it; a conversation joined
    by stamps is never bridged, and a row in another worktree is not."""
    events = [
        _brief(_ts(1), [MEM_A, MEM_B, MEM_C]),
        _tool("show", _ts(1, 1), session="sess_bridge", stamp=None, id=MEM_A),
        _tool(
            "show",
            _ts(1, 2),
            session="sess_other",
            stamp=None,
            worktree="/w/bar",
            id=MEM_B,
        ),
    ]
    assert _surfaces(events)["brief"]["opened"] == 1
    stamped = events + [_tool("search", _ts(1, 3), returned=[MEM_C])]
    stamped.append(
        _tool("show", _ts(1, 4), session="sess_bridge", stamp=None, id=MEM_C)
    )
    # The search row stamps the conversation, so unstamped rows no longer
    # bridge to it, and the first open is lost with the second.
    assert _surfaces(stamped)["brief"]["opened"] == 0


def test_a_row_stamped_for_another_conversation_does_not_count() -> None:
    """Another window's row: its conversation's hooks run beside this
    one (a hook row at or after this one's first), so its stamp holds."""
    events = [
        _brief(_ts(1), [MEM_A]),
        _tool("show", _ts(1, 1), stamp="transcript-2", id=MEM_A),
        _brief(_ts(1, 2), [MEM_B], session="transcript-2", event_id="e2"),
    ]
    assert _surfaces(events)["brief"]["opened"] == 0


def test_a_stamp_from_before_a_clear_joins_the_conversation_after_it() -> None:
    """After a /clear the server still stamps the old id, whose hooks went
    quiet before the new conversation began, so its rows are the new
    conversation's."""
    before = [
        _brief(_ts(1), [MEM_A], session="transcript-0", event_id="e0"),
        {
            "ts": _ts(1, 1),
            "session": "transcript-0",
            "kind": "turn_audited",
            "triggered_from": "stop_hook",
            "worktree_root": WORKTREE,
        },
    ]
    after = [
        _brief(_ts(1, 10), [MEM_B]) | {"source": "clear"},
        _tool("show", _ts(1, 11), stamp="transcript-0", id=MEM_B),
    ]
    brief = _surfaces(before + after)["brief"]
    assert (brief["shown"], brief["opened"]) == (2, 1)
    # A stamp no hook row names at all is read the same way.
    unnamed = _surfaces(after)["brief"]
    assert (unnamed["shown"], unnamed["opened"]) == (1, 1)
    # Once the old id's hooks run again it is another window, and its
    # stamp holds.
    again = before + after
    again.append(
        _brief(_ts(1, 12), [MEM_C], session="transcript-0", event_id="e3"),
    )
    assert _surfaces(again)["brief"]["opened"] == 0
    # A conversation that started on its own has a server of its own: the
    # stamp is the earlier one's.
    fresh = [*before, after[0] | {"source": "startup"}, after[1]]
    assert _surfaces(fresh)["brief"]["opened"] == 0


def test_only_the_shows_and_the_follow_ups_inside_the_window_count() -> None:
    events = [_brief(_ts(3), [MEM_A]), _tool("show", _ts(1), id=MEM_A)]
    end = NOW - timedelta(days=2)
    brief = _surfaces(events, start=NOW - timedelta(days=30), end=end)["brief"]
    assert (brief["shown"], brief["opened"]) == (1, 0)
    assert _surfaces(events)["brief"]["opened"] == 1
    assert _surfaces(events, start=end)["brief"]["shown"] == 0


def test_a_stamp_after_the_window_does_not_move_its_report() -> None:
    """The conversations and stamps the join reads are those of rows up
    to the window's end."""
    end = NOW - timedelta(days=2)
    base = [
        _brief(_ts(3), [MEM_A]),
        _tool("show", _ts(3, 1), stamp=None, id=MEM_A),
    ]
    later = base + [_tool("search", _ts(1), returned=[MEM_B])]
    for events in (base, later):
        assert _surfaces(events, end=end)["brief"]["opened"] == 1


def _dump(path: Path) -> list[str]:
    conn = sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True)
    try:
        return list(map(repr, conn.execute("SELECT * FROM log ORDER BY seq")))
    finally:
        conn.close()


def test_a_real_delivery_is_counted_from_the_store_alone(
    tmp_path: Path, monkeypatch: Any, capsys: pytest.CaptureFixture[str]
) -> None:
    """The prompt recall delivers through the production path, the Stop
    settles it against the reply, and the script reads both off the store,
    changes nothing in it and prints counts alone."""
    from bettermemory.hook import audit_transcript

    from .test_recall_prompt import PromptWorld

    world = PromptWorld(tmp_path)
    monkeypatch.setattr(
        "bettermemory.origin.capture_caller", lambda *a, **k: world.caller
    )
    sentence = (
        "The deploy pipeline signs every release artifact with the hardware "
        "key kept in the vault on the third floor."
    )
    memory = world.write(sentence)
    result = world.recall(
        "deploy pipeline release artifact hardware key", session_id=CONV
    )
    assert result.ids == (memory.id,)
    transcript = tmp_path / "t.jsonl"
    transcript.write_text(
        json.dumps({"type": "user", "message": {"content": "ship"}}) + "\n"
    )
    audit_transcript(
        transcript_path=transcript,
        session_id=CONV,
        config=world.config,
        store=world.store,
        assistant_message=f"Done. {sentence}",
    )
    path = Path(world.store.path)
    before = _dump(path)
    assert surface_use.main(["--store", str(path.parent), "--json"]) == 0
    told = capsys.readouterr().out
    assert json.loads(told)["recall"] == {
        "shows": 1,
        "shown": 1,
        "opened": 0,
        "used": 1,
        "used_share": 1.0,
    }
    assert surface_use.main(["--store", str(path)]) == 0
    text = capsys.readouterr().out
    assert "beside a prompt: 1 of 1 used, 100% (0 opened), shows: 1" in text
    assert "at a session's start: 0 of 0 used (0 opened), shows: 0" in text
    for private in (memory.id, "deploy", "vault", CONV, str(tmp_path)):
        assert private not in told + text
    assert _dump(path) == before


def test_a_place_without_a_store_is_named_as_such(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    with pytest.raises(SystemExit):
        surface_use.main(["--store", str(tmp_path)])
    assert "no version 9 store" in capsys.readouterr().err
    assert not (tmp_path / STORE_FILENAME).exists()
