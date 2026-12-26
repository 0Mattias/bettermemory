"""Where the session before this one ended (`sessions.find_prior_session_boundary`)."""

from __future__ import annotations

from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory.sessions import find_prior_session_boundary
from bettermemory.store import Store


@pytest.mark.parametrize("session_field", ["session", "session_id"])
@pytest.mark.parametrize("declared", ["transcript_current", "transcript_other", None])
def test_hook_boundary_uses_the_declared_conversation(
    session_field: str, declared: str | None
) -> None:
    prior = datetime(2026, 4, 1, tzinfo=timezone.utc)
    hook = datetime(2026, 4, 2, tzinfo=timezone.utc)
    events = [
        {session_field: "sess_prior", "ts": prior.isoformat()},
        {
            session_field: "transcript_current",
            "ts": hook.isoformat(),
            "triggered_from": "prompt_hook",
        },
        {session_field: "sess_current", "ts": "2026-04-03T00:00:00Z"},
    ]
    assert find_prior_session_boundary(
        events, "sess_current", current_harness_session_id=declared
    ) == (prior if declared == "transcript_current" else hook)


@pytest.mark.parametrize("session_field", ["session", "session_id"])
def test_own_hook_alone_does_not_invent_a_prior_session(session_field: str) -> None:
    events = [
        {
            session_field: "transcript_current",
            "ts": "2026-04-02T00:00:00Z",
            "triggered_from": "stop_hook",
        }
    ]
    assert (
        find_prior_session_boundary(
            events, "sess_current", current_harness_session_id="transcript_current"
        )
        is None
    )


@pytest.mark.parametrize("current", [None, ""])
def test_harness_declaration_does_not_replace_a_missing_tool_session(
    current: str | None,
) -> None:
    events = [{"session": "sess_prior", "ts": "2026-04-01T00:00:00Z"}]
    assert (
        find_prior_session_boundary(
            events, current, current_harness_session_id="transcript_current"
        )
        is None
    )


def _utc(year: int, month: int, day: int) -> datetime:
    return datetime(year, month, day, tzinfo=timezone.utc)


def _event(
    kind: str,
    *,
    ts: datetime | None = None,
    session: str = "sess_test",
    **fields: Any,
) -> dict[str, Any]:
    return {
        "ts": (ts or _utc(2026, 1, 1)).isoformat().replace("+00:00", "Z"),
        "session": session,
        "kind": kind,
        **fields,
    }


def test_find_prior_session_boundary_returns_none_when_only_current_session() -> None:
    events = [
        _event("search", ts=_utc(2026, 4, 1), session="sess_current"),
        _event("show", ts=_utc(2026, 4, 2), session="sess_current"),
    ]
    assert find_prior_session_boundary(events, "sess_current") is None


def test_find_prior_session_boundary_returns_none_when_current_session_id_missing() -> (
    None
):
    """An empty / None current session id has no baseline to delta against."""
    events = [_event("search", ts=_utc(2026, 4, 1), session="sess_a")]
    assert find_prior_session_boundary(events, None) is None
    assert find_prior_session_boundary(events, "") is None


def test_find_prior_session_boundary_returns_latest_other_session_ts() -> None:
    """The boundary is the max ts of any event NOT in current_session."""
    events = [
        _event("search", ts=_utc(2026, 4, 1), session="sess_old"),
        _event("show", ts=_utc(2026, 4, 5), session="sess_older_still"),
        _event("show", ts=_utc(2026, 4, 3), session="sess_old"),
        _event("search", ts=_utc(2026, 4, 10), session="sess_current"),
    ]
    boundary = find_prior_session_boundary(events, "sess_current")
    assert boundary == _utc(2026, 4, 5)


def test_find_prior_session_boundary_accepts_legacy_session_id_field() -> None:
    """Pre-unification archives wrote `session_id` instead of `session`.
    The boundary helper has to accept both, otherwise old archives
    would invisibly hide the prior session boundary."""
    legacy = {
        "ts": _utc(2026, 4, 1).isoformat().replace("+00:00", "Z"),
        "session_id": "sess_old",  # legacy field name
        "kind": "search",
    }
    current = _event("search", ts=_utc(2026, 4, 10), session="sess_current")
    assert find_prior_session_boundary([legacy, current], "sess_current") == _utc(
        2026, 4, 1
    )


def test_find_prior_session_boundary_skips_malformed_events() -> None:
    """Garbage entries don't poison the walk — the helper treats them
    as "no info" and keeps going."""
    events = [
        {"ts": "not-a-timestamp", "session": "sess_old", "kind": "x"},
        {"session": "sess_old", "kind": "x"},  # no ts
        _event("search", ts=_utc(2026, 4, 5), session="sess_old"),
        _event("search", ts=_utc(2026, 4, 10), session="sess_current"),
    ]
    assert find_prior_session_boundary(events, "sess_current") == _utc(2026, 4, 5)


def test_the_prior_session_is_found_without_reading_the_log(tmp_path: Path) -> None:
    start = datetime(2026, 11, 1, tzinfo=timezone.utc)
    events = [
        {
            "kind": "show",
            "session": session,
            "ts": (start + timedelta(seconds=at)).isoformat(),
        }
        for at, session in enumerate(["old"] * 500 + ["prior"] + ["me"] * 5)
    ]
    read: list[Any] = []

    def latest_first() -> Any:
        for event in reversed(events):
            read.append(event)
            yield event

    found = find_prior_session_boundary(latest_first(), "me", latest_first=True)
    assert found == find_prior_session_boundary(events, "me")
    assert found == start + timedelta(seconds=500)
    assert len(read) == 7
    with Store(tmp_path / "store") as store:
        for session in ("a", "b", "me"):
            store.record_event("show", session=session, id="m")
        stamps = [e["ts"] for e in store.iter_events_by_stamp_backward()]
        assert stamps == sorted(stamps, reverse=True) and len(stamps) == 3


def test_no_boundary_is_read_from_a_date_to_come() -> None:
    """A row another session left while the clock was ahead sets none. With
    nothing else left the answer is everything, not nothing."""
    ahead = _event("search", ts=_utc(2026, 5, 20), session="sess_ahead")
    own = _event("search", ts=_utc(2026, 4, 10), session="sess_current")
    old = _event("search", ts=_utc(2026, 4, 5), session="sess_old")
    now = _utc(2026, 4, 10)

    def boundary(*events: dict[str, Any]) -> datetime | None:
        return find_prior_session_boundary(events, "sess_current", now=now)

    assert boundary(old, ahead, own) == _utc(2026, 4, 5)
    assert boundary(ahead, own) == _utc(1970, 1, 1)
    assert boundary(own) is None
    at_now = _event("search", ts=now, session="sess_old")
    assert boundary(at_now, ahead) == now
