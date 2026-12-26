"""Fixtures: `capture`'s batches on the log (``capture_batch_store.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/capture_batch/store.rs``. This pins
it to `capture`'s `batches`, `closes`, `members`, `open_batches`,
`open_batch_for_session`, `batch_for_token`, `open_batch`, `close_batch`,
`record_member`, `deferred_review`, `relations_rows`,
`relations_answered`, `relations_pending`, `record_relations`,
`record_undo`, `undone_hashes`, `undone_ids`, `watermark`, `last_close`,
`daily_count` and `joined_by`.

Each case runs the reference function over a fresh `_Store`: a stand-in
for `Store` with the three methods capture calls. `capture_rows` answers
the rows of the asked capture kinds in seq order; `record_capture` checks
the kind, runs the guard, and appends a row one past the last seq, its
payload spelled by `log.canonical_payload` and stamped ``ts`` or, when
none is given, `ROW_TS`; `events_since` records the time it was asked
for and answers the log's events. `models.utcnow` answers `CLOCK`,
`generate_ulid` the ULIDs ``01KCAPTURE0000000000000001``, ``...02``, and
`secrets.token_bytes` eight bytes of 0x11, then of 0x22, and so on; the
case counts the draws of each.

``capture_batch_store_posix.jsonl`` holds the `daily_count` cases given a
naive ``now``, which `datetime.astimezone` reads as the machine's local
time. The generator sets ``TZ`` (`LOCAL_TZ`, five and a half hours east,
no daylight saving) around those cases and gives it back; `time.tzset` is
POSIX only, so the file is POSIX only (`generate.POSIX_ONLY`). No other
case reads the local zone. ``capture_batch_store_posix_python.jsonl``
(POSIX only and gated on the Python release, `generate.PYTHON_GATED`)
holds the naive ``now`` on 9999-12-31 before the local midnight in UTC,
which the release decides: 3.12 and later run `local_to_seconds` a second
time with the other ``fold`` to detect a gap, and that run probes the
local time a day later, past the calendar (``ValueError``); 3.11 runs it
once, with ``fold`` 0, probing only the day before, and answers. Read from
`local_timezone_from_local` in ``Modules/_datetimemodule.c`` of 3.11 and
3.12; under the pinned 3.13.13 the row is ``ValueError``, under 3.11.15
and 3.11.18 the count.

Every file: one JSON object per line, keys sorted, ASCII. The first line
is the header: ``{"k": "store", "cases", "clock", "row_ts", "local_offset",
"logs": {name: [[seq, ts, session, kind, payload], ...]}, "events":
{name: [payload text, ...]}}``. Every other line is a case:
``{"k": function, "log", "ev", "a", "o", "e", "w", "since", "draws"}``:

- ``a``: the arguments by keyword, each by `_common.neutral`, but for a
  `Batch` argument (``batch`` of `close_batch`, `record_member` and
  `joined_by`), given as ``[seq, ts, payload]`` of the `capture_open` row
  `_batch_of` reads it from;
- ``o``: the answer (null when ``e`` is set): a record as
  `gen_capture_batch._record` spells it; a list of them; `closes` as
  ``[[batch, record], ...]``; a written `LogRow` as ``[seq, ts, session,
  kind, payload]``; `batch_for_token` as ``[record, why]``; a set as its
  sorted list; `watermark` as decimal text; `deferred_review`,
  `relations_rows` and `relations_answered` by `neutral`;
  `relations_pending` as ``[[member, [ids]], ...]``;
- ``e``: what it raised (`_raised`), else null: ``[class, message]``
  when the reference's own ``raise`` statement worded it (the capture
  errors, `close_batch`'s `ValueError` for an outcome outside
  `_OUTCOMES`), ``[class]`` alone for an exception CPython raises
  (`TypeError`, `OverflowError`, `ValueError`, `UnicodeEncodeError`,
  `AssertionError`), whose text is the release's (`datetime` near
  `datetime.min` says "year 0 is out of range" in 3.13 and "year must be
  in 1..9999, not 0" in 3.14);
- ``w``: the rows written, ``[seq, ts, session, kind, payload]``;
- ``since``: the `isoformat()` of each `events_since` call;
- ``draws``: ``[utcnow, generate_ulid, token_bytes]`` calls.
"""

from __future__ import annotations

import json
import os
import sys
import time
import traceback
from collections.abc import Iterator
from contextlib import contextmanager
from datetime import datetime
from typing import Any
from unittest import mock

from bettermemory import capture
from bettermemory.log import CAPTURE_KINDS, LogRow, canonical_payload

from ._common import jsonl, neutral
from .gen_capture_batch import _record

CLOCK = "2026-11-15T10:10:00+00:00"
ROW_TS = "2026-11-15T10:05:00.000Z"
LOCAL_TZ = "XST-5:30"
LOCAL_OFFSET_SECONDS = 5 * 3600 + 30 * 60
T = "2026-11-15T10:00:00.000Z"


def _open(batch: str, token: str, session: str, **more: Any) -> str:
    return json.dumps(
        {"batch": batch, "token": token, "session_id": session, **more},
        separators=(",", ":"),
    )


def _p(**fields: Any) -> str:
    return json.dumps(fields, separators=(",", ":"))


TOK1 = "0123456789abcdef"
TOK2 = "fedcba9876543210"
TOK3 = "00000000000000aa"
TOK4 = "1111111111111111"
TOK5 = "2222222222222222"
TOK6 = "3333333333333333"

_MAIN: list[list[Any]] = [
    [1, T, "s1", "capture_open", _open("b1", TOK1, "s1", worktree_root="/w")],
    [2, "2026-11-15T09:20:00.000Z", "s2", "capture_open", _open("b2", TOK2, "s2")],
    [3, "2026-11-15T10:01:00.000Z", "s1", "capture_open", _open("b3", TOK3, "s1")],
    [
        4,
        T,
        "ss1",
        "capture_member",
        _p(
            batch="b1",
            memory_id="m1",
            body_hash="h1",
            harness_session="s1",
            server_session="ss1",
            joined_by="stop_session",
            review={"pending": ["r1", "r2", 3, "r4"]},
        ),
    ],
    [
        5,
        T,
        "ss1",
        "capture_member",
        _p(
            batch="b1",
            memory_id="m2",
            body_hash="h2",
            review={"pending": ["r3"]},
        ),
    ],
    [6, T, None, "capture_member", _p(batch="b3", memory_id="m3", body_hash="h3")],
    [
        7,
        T,
        None,
        "capture_relations",
        _p(batch="b1", answers={"m1": {"r1": "unrelated"}, "m9": {"x": "y"}}),
    ],
    [
        8,
        T,
        "s2",
        "capture_close",
        _p(batch="b2", session_id="s2", outcome="expired", watermark=0),
    ],
    [9, T, "s3", "capture_open", _open("b4", TOK4, "s3")],
    [
        10,
        T,
        "s3",
        "capture_close",
        _p(batch="b4", session_id="s3", outcome="settled", watermark=500),
    ],
    [
        11,
        T,
        "s3",
        "capture_close",
        _p(batch="b4", session_id="s3", outcome="failed", watermark=900),
    ],
    [12, "2026-11-14T23:59:59.999Z", "s3", "capture_open", _open("b5", TOK5, "s3")],
    [
        13,
        T,
        "s3",
        "capture_close",
        '{"batch":"b5","session_id":"s3","outcome":"settled",'
        '"watermark":123456789012345678901234567890}',
    ],
    [
        14,
        T,
        None,
        "capture_undo",
        '{"batch":"b1","memory_ids":["m1",5],"body_hashes":["h1",null,"h0"]}',
    ],
    [15, T, "s4", "capture_open", _open("b6", TOK6, "s4")],
    [16, T, "s4", "capture_close", _p(batch="b6", session_id="s4", outcome="failed")],
    [17, T, None, "capture_open", "[]"],
    [18, T, None, "capture_close", "{bad"],
    [19, T, None, "capture_member", "{}"],
    [20, T, None, "capture_relations", "[1]"],
    [21, T, None, "capture_undo", '{"memory_ids":"m2","body_hashes":{"h2":1}}'],
    [22, T, None, "capture_open", _open("b7", "not a token", "s5")],
    [23, T, None, "something_else", _open("b8", TOK1, "s1")],
    [
        24,
        T,
        "s3",
        "capture_close",
        _p(batch="b9", session_id="s3", outcome="interrupted", watermark=700),
    ],
]

# Two members of one batch under one memory id, answers spread over three
# closing calls (one naming another batch, one with a `batch` that is not
# a str), and a member whose review is not a dict.
_RELATIONS: list[list[Any]] = [
    [1, T, "s1", "capture_open", _open("b1", TOK1, "s1")],
    [
        2,
        T,
        None,
        "capture_member",
        _p(batch="b1", memory_id="m1", body_hash="h1", review={"pending": ["a", "b"]}),
    ],
    [
        3,
        T,
        None,
        "capture_member",
        _p(batch="b1", memory_id="m2", body_hash="h2", review={"pending": "a"}),
    ],
    [4, T, None, "capture_member", _p(batch="b1", memory_id="m3", body_hash="h3")],
    [
        5,
        T,
        None,
        "capture_member",
        _p(batch="b1", memory_id="m1", body_hash="h1b", review={"pending": ["c"]}),
    ],
    [
        6,
        T,
        None,
        "capture_member",
        _p(batch="b1", memory_id="m4", body_hash="h4", review={"pending": ["a", "a"]}),
    ],
    [
        7,
        T,
        None,
        "capture_member",
        _p(batch="b2", memory_id="m5", body_hash="h5", review={"pending": ["z"]}),
    ],
    [
        8,
        T,
        None,
        "capture_relations",
        _p(batch="b1", answers={"m1": {"a": "x", "c": "y"}, "m4": "bad"}),
    ],
    [
        9,
        T,
        None,
        "capture_relations",
        _p(batch="b1", answers={"m4": {"a": "x"}, "m1": {"a": "z", "q": 1}}),
    ],
    [10, T, None, "capture_relations", _p(batch="b2", answers={"m5": {"z": "x"}})],
    [11, T, None, "capture_relations", _p(batch=1, answers={"m1": {"b": "x"}})],
    [12, T, None, "capture_relations", _p(batch="b1", answers=["m1"])],
    [13, T, None, "capture_relations", _p(answers={"m1": {"b": "x"}})],
]

# One token on two batches, the first closed; a batch stamped with text
# that does not parse (opened at `datetime.min`); one with an offset.
_DUP: list[list[Any]] = [
    [1, T, "s1", "capture_open", _open("b1", TOK1, "s1")],
    [2, T, "s1", "capture_close", _p(batch="b1", session_id="s1")],
    [3, T, "s2", "capture_open", _open("b2", TOK1, "s2")],
    [4, "garbage", "s5", "capture_open", _open("b3", TOK4, "s5")],
    [5, "2026-11-15T15:30:00+05:30", "s6", "capture_open", _open("b4", TOK5, "s6")],
    [6, T, "s7", "capture_open", _open("b5", "0123456789ABCDEF", "s7")],
    [7, T, "s7", "capture_open", '{"batch":"b6","token":"\\ud800","session_id":"s7"}'],
]

# A batch whose stored token is a strict prefix of a well-shaped one, one
# whose token is empty (a prefix of every token), and a closing call that
# answers a member with no ids.
_EDGES: list[list[Any]] = [
    [1, T, "s1", "capture_open", _open("b1", "0123456789abcde", "s1")],
    [2, T, "s2", "capture_open", _open("b2", "", "s2")],
    [
        3,
        T,
        None,
        "capture_member",
        _p(batch="b1", memory_id="m1", body_hash="h1", review={"pending": ["a"]}),
    ],
    [4, T, None, "capture_relations", _p(batch="b1", answers={"m1": {}})],
]

_LOGS = {
    "main": _MAIN,
    "relations": _RELATIONS,
    "dup": _DUP,
    "empty": [],
    "edges": _EDGES,
}

_EVENTS = {
    "none": [],
    "harness": [
        _p(kind="search", session="sess_a", harness_session="s1", ts=T),
        _p(kind="search", session="sess_b", harness_session="other", ts=T),
    ],
    "bridge": [
        _p(kind="search", session="sess_w", worktree_root="/w", ts=T),
    ],
}


class _Store:
    def __init__(self, log: str, events: str) -> None:
        self.rows = [
            LogRow(seq, ts, ses, k, p, "", "") for seq, ts, ses, k, p in _LOGS[log]
        ]
        self.events = [json.loads(e) for e in _EVENTS[events]]
        self.written: list[LogRow] = []
        self.since: list[str] = []

    def capture_rows(self, kinds: Any, *, since_seq: int = 0) -> Iterator[LogRow]:
        names = set(kinds) & CAPTURE_KINDS
        return iter([r for r in self.rows if r.kind in names and r.seq > since_seq])

    def record_capture(
        self,
        kind: str,
        payload: Any,
        *,
        session: str | None = None,
        ts: str | None = None,
        guard: Any = None,
    ) -> LogRow:
        if kind not in CAPTURE_KINDS:
            raise ValueError(f"{kind!r} is not a capture kind")
        if guard is not None:
            guard()
        seq = (self.rows[-1].seq if self.rows else 0) + 1
        row = LogRow(
            seq,
            ROW_TS if ts is None else ts,
            session,
            kind,
            canonical_payload(dict(payload)),
            "",
            "",
        )
        self.rows.append(row)
        self.written.append(row)
        return row

    def session_events_of_kinds(self, session: str, kinds: Any) -> list[Any]:
        # `sessions.join_window` asks for the session's own /clear or
        # /resume; the native build's trait answers the joined window.
        return []

    def events_since(self, since: datetime) -> Iterator[dict[str, Any]]:
        self.since.append(since.isoformat())
        return iter(self.events)


def _log_row(row: LogRow) -> list[Any]:
    return [row.seq, row.ts, row.session, row.kind, row.payload]


def _batch_arg(spec: list[Any]) -> capture.Batch:
    seq, ts, payload = spec
    batch = capture._batch_of(LogRow(seq, ts, None, "capture_open", payload, "", ""))
    assert batch is not None
    return batch


_BATCH_ARGS = {"close_batch", "record_member", "joined_by"}


def _encode(fn: str, out: Any) -> Any:
    if fn in ("batches", "members", "open_batches"):
        return [_record(b) for b in out]
    if fn == "closes":
        return [[k, _record(v)] for k, v in out.items()]
    if fn in ("open_batch_for_session", "open_batch", "close_batch", "last_close"):
        return _record(out)
    if fn == "batch_for_token":
        return [_record(out[0]), out[1]]
    if fn in ("record_member", "record_relations", "record_undo"):
        return _log_row(out)
    if fn in ("undone_hashes", "undone_ids"):
        return sorted(out)
    if fn == "watermark":
        return str(out)
    if fn in ("deferred_review", "relations_rows", "relations_answered"):
        return neutral(out)
    if fn == "relations_pending":
        return [[k, list(v)] for k, v in out.items()]
    return out


def _raised(e: Exception) -> list[str]:
    """``e``'s outcome row: ``[class, message]`` when the reference's own
    ``raise`` statement in `capture` worded it, else ``[class]`` (an
    exception CPython raised, worded per release)."""
    last = traceback.extract_tb(e.__traceback__)[-1]
    own = last.filename == capture.__file__ and (last.line or "").startswith("raise ")
    return [type(e).__name__, str(e)] if own else [type(e).__name__]


def _case(fn: str, log: str, args: dict[str, Any], ev: str = "none") -> dict[str, Any]:
    store = _Store(log, ev)
    draws = [0, 0, 0]
    clock = datetime.fromisoformat(CLOCK)

    def utcnow() -> datetime:
        draws[0] += 1
        return clock

    def ulid() -> str:
        draws[1] += 1
        return "01KCAPTURE%016d" % draws[1]

    def token_bytes(n: int) -> bytes:
        draws[2] += 1
        return bytes([0x11 * draws[2]]) * n

    kwargs: dict[str, Any] = {}
    for name, value in args.items():
        if name == "batch" and fn in _BATCH_ARGS:
            kwargs[name] = _batch_arg(value)
        elif name == "now" and value is not None:
            kwargs[name] = datetime.fromisoformat(value)
        else:
            kwargs[name] = value
    target = getattr(capture, fn)
    with (
        mock.patch.object(capture, "utcnow", utcnow),
        mock.patch.object(capture, "generate_ulid", ulid),
        mock.patch("secrets.token_bytes", token_bytes),
    ):
        try:
            if fn == "deferred_review":
                out, err = target(**kwargs), None
            else:
                out, err = target(store, **kwargs), None
        except Exception as e:  # noqa: BLE001 - the class is the outcome
            out, err = None, _raised(e)
    return {
        "k": fn,
        "log": log,
        "ev": ev,
        "a": {
            k: (v if (k == "batch" and fn in _BATCH_ARGS) else neutral(v))
            for k, v in args.items()
        },
        "o": None if err else _encode(fn, out),
        "e": err,
        "w": [_log_row(r) for r in store.written],
        "since": store.since,
        "draws": draws,
    }


B1 = [1, T, _open("b1", TOK1, "s1", worktree_root="/w")]
B3 = [3, "2026-11-15T10:01:00.000Z", _open("b3", TOK3, "s1")]
B2 = [2, "2026-11-15T09:20:00.000Z", _open("b2", TOK2, "s2")]
B4 = [9, T, _open("b4", TOK4, "s3")]
BMIN = [4, "garbage", _open("b3", TOK4, "s5")]
BRAW = [1, T, _open("b1", TOK1, "s1")]


def _reads() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for log in _LOGS:
        rows.append(_case("batches", log, {}))
        rows.append(_case("closes", log, {}))
        rows.append(_case("members", log, {}))
        rows.append(_case("undone_hashes", log, {}))
        rows.append(_case("undone_ids", log, {}))
        rows.append(_case("relations_rows", log, {}))
    for batch in ("b1", "b3", "b2", "", "zz"):
        rows.append(_case("members", "main", {"batch": batch}))
        rows.append(_case("relations_rows", "main", {"batch": batch}))
    for batch in ("b1", "b2"):
        rows.append(_case("members", "relations", {"batch": batch}))
        rows.append(_case("relations_rows", "relations", {"batch": batch}))
        rows.append(_case("relations_answered", "relations", {"batch": batch}))
        rows.append(_case("relations_pending", "relations", {"batch": batch}))
    for batch in ("b1", "b3", "zz"):
        rows.append(_case("relations_answered", "main", {"batch": batch}))
        rows.append(_case("relations_pending", "main", {"batch": batch}))
    for now in (
        None,
        "2026-11-15T10:29:59.999+00:00",
        "2026-11-15T10:30:00+00:00",
        "2026-11-15T10:31:00+00:00",
        "2026-11-15T15:59:00+05:30",
        "2026-11-15T09:00:00+00:00",
        "2026-11-15T10:10:00",
    ):
        rows.append(_case("open_batches", "main", {"now": now}))
        for session in ("s1", "s2", "s3", "zz"):
            rows.append(
                _case(
                    "open_batch_for_session",
                    "main",
                    {"session_id": session, "now": now},
                )
            )
    rows.append(_case("open_batches", "empty", {"now": "2026-11-15T10:10:00"}))
    rows.append(_case("open_batches", "dup", {}))
    tokens: tuple[str, ...] = (TOK1, TOK2, TOK3, TOK4, TOK6, "0123456789ABCDEF")
    tokens += ("0123456789abcde", "0123456789abcdef0", " 0123456789abcdef", "")
    tokens += ("zzzzzzzzzzzzzzzz",)
    for token in tokens:
        rows.append(_case("batch_for_token", "main", {"token": token}))
    for token, now in (
        (TOK1, "2026-11-15T10:30:00+00:00"),
        (TOK1, "2026-11-15T10:29:59+00:00"),
        (TOK1, "2026-11-15T10:10:00"),
        (TOK2, "2026-11-15T10:10:00"),
        (TOK1, None),
        (TOK4, None),
        (TOK5, None),
        ("0123456789ABCDEF", None),
    ):
        rows.append(_case("batch_for_token", "dup", {"token": token, "now": now}))
    for token in (TOK1, "0123456789abcdee", "0000000000000000"):
        rows.append(_case("batch_for_token", "edges", {"token": token}))
    rows.append(_case("relations_answered", "edges", {"batch": "b1"}))
    rows.append(_case("relations_pending", "edges", {"batch": "b1"}))
    for log in ("main", "dup", "empty"):
        for session in ("s1", "s2", "s3", "s4", "zz"):
            rows.append(_case("watermark", log, {"session_id": session}))
            rows.append(_case("last_close", log, {"session_id": session}))
    for log, now in (
        ("main", None),
        ("main", "2026-11-15T23:59:59.999999+00:00"),
        ("main", "2026-11-14T23:59:59.999+00:00"),
        ("main", "2026-11-15T03:00:00+05:30"),
        ("main", "2026-11-16T00:00:00+00:00"),
        ("dup", None),
        ("dup", "0001-01-01T00:00:00+00:00"),
        ("dup", "0001-01-01T00:00:00+05:30"),
        ("dup", "9999-12-31T23:59:59-05:00"),
        ("empty", None),
    ):
        rows.append(_case("daily_count", log, {"now": now}))
    return rows


def _naive_daily() -> list[dict[str, Any]]:
    """`daily_count` given a naive ``now``: read in the local zone.

    CPython probes the local time a day before the wall time, so every
    wall time on 0001-01-01 is ``ValueError`` and the day after answers,
    as does 9999-12-30. 9999-12-31 is the release's
    (`_naive_daily_python`)."""
    return [
        _case("daily_count", log, {"now": now})
        for log, now in (
            ("main", "2026-11-15T10:10:00"),
            ("main", "2026-11-15T05:29:00"),
            ("dup", "0001-01-01T05:29:59"),
            ("dup", "0001-01-01T23:59:59.999999"),
            ("dup", "0001-01-02T00:00:00"),
            ("dup", "9999-12-30T23:59:59.999999"),
        )
    ]


def _naive_daily_python() -> list[dict[str, Any]]:
    """`daily_count` given a naive ``now`` on 9999-12-31, before the local
    midnight in UTC: 3.12 and later also probe the local time a day after
    the wall time (the second `local_to_seconds` run, with the other
    ``fold``, that detects a gap), which is past the calendar, so the
    answer is ``ValueError``; 3.11 probes only the day before and counts
    the batches. From 18:30 on the wall time itself is past the calendar
    in UTC under every release."""
    return [_case("daily_count", "dup", {"now": "9999-12-31T00:00:00"})]


def _writes() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []

    def open_args(**over: Any) -> dict[str, Any]:
        args: dict[str, Any] = {
            "session_id": "s9",
            "transcript_bytes": 4096,
            "offset": 120,
        }
        args.update(over)
        return args

    for log, over in (
        ("empty", {}),
        ("main", {}),
        ("main", {"session_id": "s1"}),
        ("main", {"session_id": "s2"}),
        ("main", {"session_id": "s3"}),
        ("main", {"session_id": "s1", "now": "2026-11-15T10:31:00+00:00"}),
        ("main", {"session_id": "s1", "now": "2026-11-15T10:10:00"}),
        ("empty", {"now": "2026-11-15T10:10:00"}),
        ("empty", {"now": "2026-11-15T12:00:00.5+02:00"}),
        ("empty", {"token": "abc"}),
        ("empty", {"token": ""}),
        ("empty", {"token": None}),
        (
            "empty",
            {
                "mode": "checkpoint_compacted",
                "transcript_path": "/t.jsonl",
                "worktree_root": "/w",
                "offset": 2**80,
                "transcript_bytes": -1,
            },
        ),
        ("empty", {"offset": True, "transcript_bytes": False}),
        ("empty", {"session_id": ""}),
        ("empty", {"mode": "", "transcript_path": "", "worktree_root": ""}),
        ("empty", {"session_id": "s\xe9　"}),
    ):
        rows.append(_case("open_batch", log, open_args(**over)))

    for log, closing, close_over in (
        ("main", B1, {}),
        ("main", B1, {"outcome": "interrupted", "watermark": 0}),
        ("main", B1, {"outcome": "failed", "now": "2026-11-15T10:10:00"}),
        ("main", B2, {}),
        ("main", B4, {}),
        ("main", B3, {"watermark": 2**70, "transcript_bytes": True}),
        ("main", B1, {"outcome": "bogus"}),
        ("main", B1, {"outcome": ""}),
        ("relations", BRAW, {}),
        ("empty", BRAW, {"outcome": "expired"}),
    ):
        close_args: dict[str, Any] = {
            "batch": closing,
            "outcome": "settled",
            "watermark": 8192,
            "transcript_bytes": 9000,
        }
        close_args.update(close_over)
        rows.append(_case("close_batch", log, close_args))

    review = {"review_id": "r", "unsafe": 0.25, "pending": ["a"], "n": None}
    member_overs: list[dict[str, Any]] = [
        {},
        {"harness_session": "h", "server_session": "ss", "joined_by": "bridge"},
        {"review": review},
        {"review": {}},
        {"body": "  Hello\tWORLD 　 stra\xdfe "},
        {"body": "a\ud800b"},
        {"memory_id": "", "joined_by": ""},
    ]
    for member_over in member_overs:
        member_args: dict[str, Any] = {
            "batch": B1,
            "memory_id": "m7",
            "body": "body text",
            "harness_session": None,
            "server_session": None,
            "joined_by": "stop_session",
        }
        member_args.update(member_over)
        rows.append(_case("record_member", "main", member_args))

    for batch_id, payload, session in (
        ("b1", {}, None),
        ("b1", {"answers": {"m1": {"r2": "unrelated"}}, "changed": ["x"]}, "ss"),
        ("b1", {"batch": "other", "z": 1.5}, None),
        ("", {"a": [1, None, True]}, "s"),
    ):
        rows.append(
            _case(
                "record_relations",
                "main",
                {"batch": batch_id, "payload": payload, "session": session},
            )
        )
    for log, undo_id, ids, session in (
        ("main", "b1", ["m1", "m2"], None),
        ("main", "b1", ["m2", "m2", "zz"], "s"),
        ("main", "b1", [], None),
        ("main", "b3", ["m1", "m3"], None),
        ("relations", "b1", ["m1", "m4"], None),
        ("empty", "b1", ["m1"], None),
    ):
        rows.append(
            _case(
                "record_undo",
                log,
                {"batch": undo_id, "memory_ids": ids, "session": session},
            )
        )
    return rows


def _deferred() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    base: dict[str, Any] = {
        "review_id": "rv1",
        "unsafe": 0.1,
        "secret": 0.0,
        "tau": [0.5, 0.25],
        "relation": {"m1": "unrelated", "m2": "supersedes"},
        "related": [("m1", True), ("m2", False)],
        "cue_linked": ["m2"],
        "claim_sized": True,
        "declared": ["m3"],
        "pending": ["m4", "m5"],
    }
    rows.append(_case("deferred_review", "empty", base))
    rows.append(
        _case(
            "deferred_review",
            "empty",
            {**base, "standing": ["m1"], "said": True, "write_standing": True},
        )
    )
    rows.append(
        _case(
            "deferred_review",
            "empty",
            {
                **base,
                "unsafe": 1.0,
                "secret": 1e-300,
                "tau": [],
                "relation": {},
                "related": [],
                "cue_linked": [],
                "claim_sized": False,
                "declared": [],
                "pending": [],
            },
        )
    )
    return rows


def _joins() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for ev in ("none", "harness", "bridge"):
        for batch in (B1, B3):
            for harness, server in (
                ("s1", None),
                ("s1", "zz"),
                (None, None),
                (None, "sess_a"),
                ("other", "sess_a"),
                ("other", "sess_b"),
                ("", "sess_w"),
                (None, "sess_w"),
            ):
                rows.append(
                    _case(
                        "joined_by",
                        "main",
                        {
                            "batch": batch,
                            "harness_session": harness,
                            "server_session": server,
                        },
                        ev,
                    )
                )
    for harness, server in (("s5", "x"), (None, "x"), (None, None)):
        rows.append(
            _case(
                "joined_by",
                "dup",
                {"batch": BMIN, "harness_session": harness, "server_session": server},
            )
        )
    return rows


def _tzset() -> None:
    if sys.platform != "win32":
        time.tzset()


@contextmanager
def _local_zone() -> Iterator[None]:
    old = os.environ.get("TZ")
    os.environ["TZ"] = LOCAL_TZ
    _tzset()
    try:
        yield
    finally:
        if old is None:
            del os.environ["TZ"]
        else:
            os.environ["TZ"] = old
        _tzset()


def _file(rows: list[dict[str, Any]]) -> bytes:
    header = {
        "k": "store",
        "cases": len(rows),
        "clock": CLOCK,
        "row_ts": ROW_TS,
        "local_offset": LOCAL_OFFSET_SECONDS,
        "logs": _LOGS,
        "events": _EVENTS,
    }
    return jsonl([header, *rows])


def generate() -> dict[str, bytes]:
    """``capture_batch_store.jsonl``: not gated; no case reads the local
    zone."""
    return {
        "capture_batch_store.jsonl": _file(
            [*_reads(), *_writes(), *_deferred(), *_joins()]
        )
    }


def generate_posix() -> dict[str, bytes]:
    """``capture_batch_store_posix.jsonl``: POSIX only (``POSIX_ONLY``),
    `time.tzset` is not on Windows."""
    with _local_zone():
        rows = _naive_daily()
    return {"capture_batch_store_posix.jsonl": _file(rows)}


def generate_posix_python() -> dict[str, bytes]:
    """``capture_batch_store_posix_python.jsonl``: POSIX only
    (``POSIX_ONLY``) and gated on the Python release (``PYTHON_GATED``):
    3.11 answers where 3.12 and later raise (`_naive_daily_python`)."""
    with _local_zone():
        rows = _naive_daily_python()
    return {"capture_batch_store_posix_python.jsonl": _file(rows)}
