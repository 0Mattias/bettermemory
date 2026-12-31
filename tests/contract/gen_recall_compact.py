"""Fixtures: the compact signal's resolution (``recall_compact.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/recall/compact.rs``. This pins
`recall.confirm_compaction` and, through it, `_attribute_compaction`,
over the real `RecallState` (`recall_state`) rebuilt from scripted rows,
with the settlement `recall_settle.settle_unused` the confirmation runs.

The transcript reads of `recall_brief` (`_marker_near`,
`_session_went_on`, `_subagent_marker_near`), `origin.capture_caller`,
both recorders (`recall.Recorder`, `recall_settle.Recorder`) and
`recall_settle.joined_sessions` are scripted fakes that log each call, so
every row is the reference's order of effects over recorded answers.

Not gated: ids are ASCII, every clock is a fixed text with a whole
offset, and no row holds an exception's message (an error is its class).

The first line is the header (``{"k": "consts", ...}``: the constants,
the key and the count of the lines after it). Every other line is
``{"k": "case", "name": ..., "c": case, "log": calls, "o": answer, "end":
entries}``. A case holds:

- ``rows``: the session's rows as JSON text (the store's
  `session_events_of_kinds` answers them for every scope; ``fail``: it
  raises `sqlite3.OperationalError` after that many rows);
- ``now`` (default ``NOW``), ``tp`` (the transcript path, default
  ``TP``; null for none), ``cwd``, ``tf`` (default ``prompt_hook``),
  ``tel`` (default true), ``origin`` (absent: captured; else the given
  caller's worktree root, which may be null);
- ``state``: the caller's state's ``max``, ``idle`` and ``agent``;
  ``agent``: the subagent given, ``[id, type]``;
- ``near``: what `_marker_near` answers (null, ``[key, iso]`` or
  ``"!raise"``); ``on``: what `_session_went_on` answers (a bool or
  ``"!raise"``); ``sub``: what `_subagent_marker_near` answers (null,
  ``[agent_id, agent_type, key, iso]`` or ``"!raise"``), and ``during``:
  ``"forget"`` to forget the session's state while the subagent read
  runs, ``"forget_near"`` while `_marker_near` runs; ``cap``: the
  captured worktree root (or ``"!raise"``); ``rec_raise``: the recorder
  raises on ``segment_opened``;
- ``hooks``: how many hooks in turn ask (default 1; ``o`` is the last
  one's answer);
- ``ev``, ``recent``, ``joined``: what the settlement's reads answer.

A raise of a fake is `OSError` (the transcript reads, the capture) or
`RuntimeError` (the recorder). ``log`` lists the calls in order:
``["sev", session]`` (the state's session read), ``["near", path, at]``,
``["on", path, at, opened_on]``, ``["sub", path, at]``, ``["cap",
cwd]``, ``["recorder", session_id, enabled, worktree_root,
triggered_from]``, ``["rec", kind, fields]``, ``["es", since]``,
``["eok", kinds, since]``, ``["joined", n, harness_session,
worktree_root]``, in `gen_recall_settle._plain`'s form. ``o`` is the view
(`gen_recall_state._view_form`), null, or ``{"err": class}``; ``end`` is
the caller's state afterwards, each ``[key, _held_form]``.
"""

from __future__ import annotations

import json
import sqlite3
from contextlib import ExitStack
from datetime import datetime
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import origin, recall, recall_settle, sessions
from bettermemory import recall_state as rs
from bettermemory.transcript import CompactMarker

from ._common import jsonl
from .gen_recall_settle import _plain
from .gen_recall_state import _held_form, _view_form

HARNESS = "claude-code"
SESSION = "S1"
NOW = "2026-01-01T12:06:00+00:00"
TP = "/t/S1.jsonl"


def _ts(minute: int, day: str = "2026-01-01") -> str:
    """A row stamp at 12:`minute` (or 11:`minute` in year 1), Z form."""
    hour = 11 if day.startswith("0001") else 12
    return f"{day}T{hour}:{minute:02d}:00.000Z"


def _row(kind: str, minute: int, **extra: Any) -> dict[str, Any]:
    return {"kind": kind, "ts": _ts(minute), "session_id": SESSION, **extra}


RECALL1 = _row("prompt_recall", 1, shown_ids=["a"], event_id="E1", segment=0)
BRIEF4 = _row(
    "session_brief",
    4,
    source="compact",
    ids=["b", "c"],
    event_id="E4",
    marker_absent=True,
    segment=0,
)
BASE = [RECALL1, BRIEF4]
AGENT_ROW = _row(
    "segment_opened", 3, segment=3, marker="mA", agent_id="A1", agent_from="payload"
)
NEAR = ["m1", "2026-01-01T12:04:10+00:00"]
SUB = ["A1", "Explore", "mA", "2026-01-01T12:04:05+00:00"]
SUB_UNTYPED = ["A2", None, "mB", "2026-01-01T12:04:05+00:00"]


def _text(rows: list[dict[str, Any]]) -> str:
    return json.dumps(rows)


class _Fakes:
    """The store, the transcript reads, the capture, the recorders and the
    join, each logging its calls."""

    def __init__(self, case: dict[str, Any], state: Any) -> None:
        self.case = case
        self.state = state
        self.log: list[Any] = []

    # the store
    def session_events_of_kinds(self, session: str, kinds: Any) -> Any:
        if kinds == sessions._START_KINDS:
            # `sessions.join_window` asks for the session's own /clear or
            # /resume; the native build's trait answers the joined window.
            return
        assert tuple(kinds) == rs._STATE_KINDS
        self.log.append(["sev", session])
        rows = json.loads(self.case["rows"])
        fail = self.case.get("fail")
        for i, row in enumerate(rows):
            if fail is not None and i == fail:
                raise sqlite3.OperationalError("disk I/O error")
            yield row
        if fail is not None and fail >= len(rows):
            raise sqlite3.OperationalError("disk I/O error")

    def events_since(self, since: datetime) -> list[dict[str, Any]]:
        self.log.append(["es", since])
        return [dict(e) for e in self.case.get("recent", [])]

    def events_of_kinds(self, kinds: Any, *, since: datetime) -> list[dict[str, Any]]:
        self.log.append(["eok", list(kinds), since])
        return [dict(e) for e in self.case.get("ev", [])]

    def joined(
        self, events_: list[Any], *, harness_session: str, worktree_root: str | None
    ) -> set[str]:
        self.log.append(["joined", len(events_), harness_session, worktree_root])
        return set(self.case.get("joined", []))

    # the transcript reads
    def marker_near(self, path: str | None, at: datetime) -> Any:
        self.log.append(["near", path, at])
        if self.case.get("during") == "forget_near":
            self.state.forget((HARNESS, SESSION))
        near = self.case.get("near")
        if near == "!raise":
            raise OSError("transcript")
        if near is None:
            return None
        return CompactMarker(key=near[0], at=datetime.fromisoformat(near[1]))

    def went_on(self, path: str | None, at: datetime, opened_on: str | None) -> bool:
        self.log.append(["on", path, at, opened_on])
        on = self.case.get("on", False)
        if on == "!raise":
            raise OSError("transcript")
        return bool(on)

    def sub_near(self, path: str | None, at: datetime) -> Any:
        self.log.append(["sub", path, at])
        if self.case.get("during") == "forget":
            self.state.forget((HARNESS, SESSION))
        sub = self.case.get("sub")
        if sub == "!raise":
            raise OSError("subagents")
        if sub is None:
            return None
        agent = rs.Subagent(
            agent_id=sub[0], agent_type=sub[1], found_by=rs.AGENT_FROM_TRANSCRIPT
        )
        return agent, CompactMarker(key=sub[2], at=datetime.fromisoformat(sub[3]))

    # the capture
    def capture(self, cwd: Any = None) -> Any:
        self.log.append(["cap", cwd])
        cap = self.case.get("cap", "/w")
        if cap == "!raise":
            raise OSError("capture")
        return SimpleNamespace(worktree_root=cap)

    # the recorders
    def recorder(self, **kw: Any) -> Any:
        self.log.append(
            [
                "recorder",
                kw["session_id"],
                kw["enabled"],
                kw["worktree_root"],
                kw["triggered_from"],
            ]
        )
        return self

    def record(self, kind: str, **fields: Any) -> None:
        self.log.append(["rec", kind, fields])
        if kind == "segment_opened" and self.case.get("rec_raise"):
            raise RuntimeError("store")


def _run(case: dict[str, Any]) -> dict[str, Any]:
    spec = case.get("state", {})
    state = rs.RecallState(
        max_sessions=spec.get("max", rs.STATE_MAX_SESSIONS),
        idle_seconds=spec.get("idle", rs.STATE_IDLE_SECONDS),
        agent_id=spec.get("agent"),
    )
    f = _Fakes(case, state)
    agent = case.get("agent")
    kwargs: dict[str, Any] = {}
    if "origin" in case:
        kwargs["origin"] = SimpleNamespace(worktree_root=case["origin"])
    with ExitStack() as stack:
        for target, name, fake in (
            (recall, "_marker_near", f.marker_near),
            (recall, "_session_went_on", f.went_on),
            (recall, "_subagent_marker_near", f.sub_near),
            (recall, "Recorder", f.recorder),
            (recall_settle, "Recorder", f.recorder),
            (recall_settle, "joined_sessions", f.joined),
            (origin, "capture_caller", f.capture),
        ):
            stack.enter_context(mock.patch.object(target, name, fake))
        try:
            got: Any = None
            for _ in range(case.get("hooks", 1)):
                got = recall.confirm_compaction(
                    store=f,  # type: ignore[arg-type]
                    state=state,
                    key=(HARNESS, SESSION),
                    transcript_path=case.get("tp", TP),
                    cfg=SimpleNamespace(  # type: ignore[arg-type]
                        telemetry=SimpleNamespace(enabled=case.get("tel", True))
                    ),
                    triggered_from=case.get("tf", "prompt_hook"),
                    now=datetime.fromisoformat(case.get("now", NOW)),
                    cwd=case.get("cwd"),
                    agent=None if agent is None else rs.Subagent.from_payload(*agent),
                    **kwargs,
                )
            answer: Any = None if got is None else _view_form(got)
        except (
            OSError,
            RuntimeError,
            TypeError,
            OverflowError,
            sqlite3.OperationalError,
        ) as exc:
            answer = {"err": type(exc).__name__}
    end = [[list(k), _held_form(e)] for k, e in state._sessions.items()]
    return {"log": _plain(f.log), "o": answer, "end": end}


_OPENED_M0 = _row("segment_opened", 2, segment=1, marker="m0", source="compact")
_BIG = _row("segment_opened", 2, segment=9223372036854775807, marker="m0")
_BRIEF_E2 = _row("session_brief", 2, ids=["b", "c"], event_id="E2", segment=0)
_AGENT_SIGNAL = _row(
    "session_brief",
    4,
    source="compact",
    ids=["x"],
    event_id="EA",
    marker_absent=True,
    agent_id="A1",
    agent_type="Explore",
)
_SHOW_A = {"kind": "show", "ts": _ts(5), "session": SESSION, "id": "a"}
_YEAR1 = [
    {**RECALL1, "ts": _ts(1, "0001-01-01")},
    {**BRIEF4, "ts": _ts(4, "0001-01-01")},
]

_TAKE = {"on": True, "sub": SUB}

CASES: list[tuple[str, dict[str, Any]]] = [
    ("no rows", {"rows": _text([])}),
    ("no pending signal", {"rows": _text([RECALL1])}),
    ("a marker answered", {"rows": _text(BASE), "near": NEAR}),
    (
        "a marker before the wait",
        {"rows": _text(BASE), "near": NEAR, "now": "2026-01-01T12:04:30+00:00"},
    ),
    (
        "the marker read as the one opened on",
        {
            "rows": _text([_OPENED_M0, {**BRIEF4, "segment": 1}]),
            "near": ["m0", "2026-01-01T12:02:00+00:00"],
            "on": False,
        },
    ),
    (
        "the opened-on marker then the wait taken back",
        {
            "rows": _text([_OPENED_M0, {**BRIEF4, "segment": 1}]),
            "near": ["m0", "2026-01-01T12:02:00+00:00"],
            **_TAKE,
        },
    ),
    (
        "no marker before the wait",
        {"rows": _text(BASE), "now": "2026-01-01T12:04:59.999999+00:00", **_TAKE},
    ),
    (
        "no marker at the wait, went on false",
        {"rows": _text(BASE), "now": "2026-01-01T12:05:00+00:00", "on": False},
    ),
    (
        "no marker at the wait, taken back",
        {"rows": _text(BASE), "now": "2026-01-01T12:05:00+00:00", **_TAKE},
    ),
    ("went on, no subagent found", {"rows": _text(BASE), "on": True, "sub": None}),
    *(
        (
            f"went on, no subagent found, {name}",
            {"rows": _text(BASE), "on": True, "sub": None, "hooks": 2, "now": now},
        )
        for name, now in (
            ("at the hooks' timeout: looked for again", "2026-01-01T12:14:00+00:00"),
            ("past it: looked for once", "2026-01-01T12:14:00.000001+00:00"),
        )
    ),
    (
        "not gone on yet: the next hook looks again",
        {
            "rows": _text(BASE),
            "on": False,
            "hooks": 2,
            "now": "2026-01-01T13:00:00+00:00",
        },
    ),
    ("a subagent found, the next segment", {"rows": _text(BASE), **_TAKE}),
    (
        "a subagent found, its scope's segment equal",
        {"rows": _text([AGENT_ROW, *BASE]), **_TAKE},
    ),
    (
        "a subagent found, its scope on another marker",
        {"rows": _text([{**AGENT_ROW, "marker": "mZ"}, *BASE]), **_TAKE},
    ),
    ("a subagent with no type", {"rows": _text(BASE), "on": True, "sub": SUB_UNTYPED}),
    ("the take-back answers None", {"rows": _text(BASE), **_TAKE, "during": "forget"}),
    (
        "the signal resolved while the marker is read",
        {"rows": _text(BASE), "near": NEAR, "during": "forget_near"},
    ),
    (
        "a withdrawn brief with its event id",
        {"rows": _text(BASE), **_TAKE, "tel": False},
    ),
    (
        "nothing withdrawn, an event id held",
        {"rows": _text([RECALL1, _BRIEF_E2, BRIEF4]), **_TAKE},
    ),
    (
        "a signal with no event id",
        {
            "rows": _text(
                [RECALL1, {k: v for k, v in BRIEF4.items() if k != "event_id"}]
            ),
            **_TAKE,
        },
    ),
    (
        "an agent given, a marker",
        {
            "rows": _text([RECALL1, _AGENT_SIGNAL]),
            "state": {"agent": "A1"},
            "agent": ["A1", "Explore"],
            "near": NEAR,
        },
    ),
    (
        "an agent given, no marker past the wait",
        {
            "rows": _text([RECALL1, _AGENT_SIGNAL]),
            "state": {"agent": "A1"},
            "agent": ["A1", None],
            **_TAKE,
        },
    ),
    (
        "telemetry off",
        {"rows": _text(BASE), "near": NEAR, "tel": False, "tf": "session_start"},
    ),
    ("an origin given", {"rows": _text(BASE), "near": NEAR, "origin": "/o"}),
    (
        "an origin given without a root",
        {"rows": _text(BASE), "near": NEAR, "origin": None},
    ),
    ("an origin given, taken back", {"rows": _text(BASE), **_TAKE, "origin": "/o"}),
    ("a cwd captured", {"rows": _text(BASE), "near": NEAR, "cwd": "/c", "cap": None}),
    ("no transcript path", {"rows": _text(BASE), "tp": None, **_TAKE}),
    (
        "the settlement reads a show",
        {
            "rows": _text(BASE),
            "near": NEAR,
            "ev": [_SHOW_A],
            "recent": [_SHOW_A],
            "joined": ["J"],
        },
    ),
    (
        "a caller state with other limits",
        {"rows": _text(BASE), "state": {"max": 2, "idle": 600}, **_TAKE},
    ),
    (
        "a caller state with other limits, a marker",
        {"rows": _text(BASE), "state": {"max": 2, "idle": 600}, "near": NEAR},
    ),
    (
        "other limits in year 1",
        {
            "rows": _text(_YEAR1),
            "state": {"idle": 3600},
            "now": "0001-01-01T11:06:00+00:00",
            **_TAKE,
        },
    ),
    (
        "a segment past i64, a marker",
        {
            "rows": _text([_BIG, {**BRIEF4, "segment": 9223372036854775807}]),
            "near": NEAR,
        },
    ),
    (
        "a scope segment past i64",
        {
            "rows": _text(
                [{**AGENT_ROW, "segment": 9223372036854775807, "marker": "mZ"}, *BASE]
            ),
            **_TAKE,
        },
    ),
    ("the marker read raises", {"rows": _text(BASE), "near": "!raise"}),
    ("went on raises", {"rows": _text(BASE), "on": "!raise"}),
    ("the subagent read raises", {"rows": _text(BASE), "on": True, "sub": "!raise"}),
    ("the capture raises", {"rows": _text(BASE), "near": NEAR, "cap": "!raise"}),
    (
        "the capture raises on the take-back",
        {"rows": _text(BASE), **_TAKE, "cap": "!raise"},
    ),
    ("the recorder raises", {"rows": _text(BASE), "near": NEAR, "rec_raise": True}),
    (
        "the recorder raises on the take-back",
        {"rows": _text(BASE), **_TAKE, "rec_raise": True},
    ),
    ("the store read fails", {"rows": _text(BASE), "fail": 1, "near": NEAR}),
    ("a naive clock", {"rows": _text(BASE), "now": "2026-01-01T12:06:00", **_TAKE}),
]


def generate() -> dict[str, bytes]:
    rows = [
        {"k": "case", "name": name, "c": case, **_run(case)} for name, case in CASES
    ]
    header = {
        "k": "consts",
        "rule": rs.RULE,
        "wait": recall.SUBAGENT_WAIT_SECONDS,
        "withdrawn": rs.WITHDRAWN_FIELD,
        "key": [HARNESS, SESSION],
        "now": NOW,
        "tp": TP,
        "n": len(rows),
    }
    return {"recall_compact.jsonl": jsonl([header, *rows])}
