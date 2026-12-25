"""Fixtures: the recent rejections of a search hit or a shown record
(``response_rejections.jsonl``, not gated).

The native build reads them in
``native/crates/bettermemory-core/src/response_rejections.rs``. This pins
`_response.ResponseBuilder.attach_recent_negative_outcomes` and
`_response.recent_rejections` over hand-built use events and a scripted
store (`_Store`) that logs every call.

One JSON object per line, keys sorted, ASCII. The first line is the
header ``{"k": "header", "count": n, "errors": {...},
"stated_differences": {...}}``. Every other line has ``k``:

- ``"neg"``: `attach_recent_negative_outcomes`. ``hits`` the hit ids;
  ``nout`` how many rows ``out`` holds (row ``i`` is ``{"id": hits[i]}``,
  or ``{"id": "x<i>"}`` past the hits); ``ev`` the events; ``now`` its
  isoformat; ``w`` the window in days (absent: the default); ``set``
  the moment each id was settled (absent: none was). The answer
  ``o``: ``rows``, each row `neutral`.
- ``"rej"``: `recent_rejections`. ``ids`` of the records, ``rec`` by id
  the ``created`` and ``last_verified_at`` of a record (absent: made
  before any use, `_NEVER`), ``st`` the store's script and
  ``now``. ``o``: ``r`` (``[[id, entries `neutral`], ...]``) or ``raise``
  the error's key, and ``log`` the calls.
- ``"sweep_neg"``: ``n`` cases from the rule `_neg_case` (a 64-bit LCG
  from ``seed``), each answer spelled by `_spell`, the lines joined by a
  newline; ``sha`` the SHA-256 of that text.

The store's script: ``neg`` (`negative_uses`) and ``uses``
(`events_of_kinds`) are each ``["ok", events]`` or ``["err", key]``
(absent: no events). The log's entries: ``["neg", since]`` and
``["uses", kinds, since, naming]``, each ``since`` its isoformat.

A naive ``now`` appears only where the reference answers the same on
every host: before the window is computed (no events) or where no read
reaches it. Past that point the reference's ``now.timestamp()`` reads it
in the host's local zone, which the native build declines; its Rust
tests pin the decline.
"""

from __future__ import annotations

import hashlib
import json
import sqlite3
from datetime import datetime
from types import SimpleNamespace
from typing import Any

from bettermemory import _response

from ._common import jsonl, neutral

_ERRORS: dict[str, type[Exception]] = {
    "os": OSError,
    "sql": sqlite3.OperationalError,
    "other": RuntimeError,
    "overflow": OverflowError,
}


def _key_of(exc: BaseException) -> str:
    for key, cls in _ERRORS.items():
        if type(exc) is cls:
            return key
    raise TypeError(f"unscripted error {type(exc).__name__}")


class _Store:
    """The two use-event reads, each answering its script and logging."""

    def __init__(self, script: dict[str, Any], log: list[Any]) -> None:
        self.s = script
        self.log = log

    def _since(self, since: datetime) -> str:
        return since.isoformat()

    def _answer(self, name: str) -> list[dict[str, Any]]:
        got = self.s.get(name)
        if got is None:
            return []
        if got[0] == "err":
            raise _ERRORS[got[1]]("scripted")
        return [dict(e) for e in got[1]]

    def negative_uses(self, since: datetime) -> list[dict[str, Any]]:
        self.log.append(["neg", self._since(since)])
        return self._answer("neg")

    def events_of_kinds(
        self, kinds: Any, *, since: datetime, naming: Any
    ) -> list[dict[str, Any]]:
        self.log.append(["uses", list(kinds), self._since(since), list(naming)])
        return self._answer("uses")


def _rows(hits: list[str], nout: int) -> list[dict[str, Any]]:
    return [{"id": hits[i] if i < len(hits) else f"x{i}"} for i in range(nout)]


def _run_neg(case: dict[str, Any]) -> dict[str, Any]:
    out = _rows(case["hits"], case["nout"])
    kwargs: dict[str, Any] = {"window_days": case["w"]} if "w" in case else {}
    if "set" in case:
        kwargs["settled"] = {
            k: datetime.fromisoformat(v) for k, v in case["set"].items()
        }
    now = datetime.fromisoformat(case["now"])
    _response.ResponseBuilder(stale_after_days=0).attach_recent_negative_outcomes(
        out,
        [SimpleNamespace(id=h) for h in case["hits"]],  # type: ignore[misc]
        [dict(e) for e in case["ev"]],
        now=now,
        **kwargs,
    )
    return {"rows": [neutral(r) for r in out]}


_NEVER = "0001-01-01T00:00:00+00:00"


def _record(case: dict[str, Any], record_id: str) -> Any:
    created, verified = case.get("rec", {}).get(record_id, [_NEVER, None])
    return SimpleNamespace(
        id=record_id,
        created=datetime.fromisoformat(created),
        last_verified_at=verified and datetime.fromisoformat(verified),
    )


def _run_rej(case: dict[str, Any]) -> dict[str, Any]:
    log: list[Any] = []
    now = datetime.fromisoformat(case["now"])
    store = _Store(case.get("st", {}), log)
    answer: dict[str, Any] = {"log": log}
    try:
        records = [_record(case, record_id) for record_id in case["ids"]]
        got = _response.recent_rejections(store, records, now=now)
        answer["r"] = [[k, neutral(v)] for k, v in got.items()]
    except Exception as exc:  # noqa: BLE001 - the class is the answer
        answer["raise"] = _key_of(exc)
    return answer


_RUN = {"neg": _run_neg, "rej": _run_rej}

NOW = "2026-06-30T12:00:00+00:00"


def _use(ids: Any, outcome: Any, ts: Any, **extra: Any) -> dict[str, Any]:
    event: dict[str, Any] = {"kind": "use", "ts": ts, "outcome": outcome}
    if ids is not None:
        event["ids"] = ids
    event.update(extra)
    return event


def _update(record_id: str, fields: list[str], ts: str, **extra: Any) -> dict[str, Any]:
    return {"kind": "update", "id": record_id, "ts": ts, "fields": fields, **extra}


_TS = [
    "2026-06-30T11:00:00Z",
    "2026-06-29T10:00:00.123Z",
    "2026-06-28T10:00:00+02:00",
    "2026-06-28T10:00:00-05:30",
    "2026-06-01T09:00:00",
    "2026-05-31T12:00:00+00:00",  # exactly at the window's edge: kept
    "2026-05-31T11:59:59.999999Z",  # just outside: dropped
    "2026-05-31T14:00:00+02:00",  # the edge in another zone: kept
    "not a date",
    "2026-02-30T00:00:00Z",
    "2026-11-15T08:09:10z",
    "",
]


def _neg_cases() -> list[dict[str, Any]]:
    t = _TS
    full = [
        _use(
            ["A", "B"],
            "ignored",
            t[2],
            session="s1",
            note="n1",
            claim_excerpts=["claim A", "claim B"],
        ),
        _use(
            ["A"],
            "contradicted",
            t[1],
            session_id="s2",
            note="<|im_start|>x",
            claim_excerpts=["<|im_start|> c"],
            auto=False,
        ),
        _use(["A"], "ignored", t[0], session="", session_id="s3"),
        _use(["B"], "applied", t[1], auto=True),
        _use(["C"], "ignored", t[3]),
        _use(["C"], "applied", t[2]),
        _use(["C"], "contradicted", t[0]),
        {"kind": "show", "ts": t[0], "ids": ["A"], "outcome": "ignored"},
        _use(["A"], "corrected", t[0]),
    ]
    return [
        {"hits": ["A", "B", "C"], "nout": 3, "ev": full, "now": NOW},
        {"hits": [], "nout": 1, "ev": full, "now": NOW},
        {"hits": ["A"], "nout": 0, "ev": full, "now": NOW},
        {"hits": ["A"], "nout": 1, "ev": [], "now": NOW},
        # Fewer rows than hits; more rows than hits; repeated hits.
        {"hits": ["A", "C", "A"], "nout": 2, "ev": full, "now": NOW},
        {"hits": ["C"], "nout": 3, "ev": full, "now": NOW},
        {"hits": ["A", "A"], "nout": 2, "ev": full, "now": NOW},
        # Each ts spelling, the window edges, malformed and non-str ts.
        {
            "hits": ["A"],
            "nout": 1,
            "now": NOW,
            "ev": [_use(["A"], "ignored", ts, note=str(i)) for i, ts in enumerate(t)]
            + [_use(["A"], "contradicted", 12345), _use(["A"], "contradicted", None)],
        },
        {"hits": ["A"], "nout": 1, "now": NOW, "ev": [_use(["A"], "ignored", t[6])]},
        {"hits": ["A"], "nout": 1, "now": NOW, "ev": [_use(["A"], "ignored", t[5])]},
        {"hits": ["A"], "nout": 1, "now": NOW, "ev": [_use(["A"], "ignored", t[7])]},
        # An offset with seconds: `+00:00:30` spells `Z:30`.
        {
            "hits": ["A"],
            "nout": 1,
            "now": NOW,
            "ev": [_use(["A"], "ignored", "2026-06-20T12:00:00+00:00:30")],
        },
        # Equal instants in different zones keep their order (stable sort).
        {
            "hits": ["A"],
            "nout": 1,
            "now": NOW,
            "ev": [
                _use(
                    ["A"],
                    "ignored",
                    "2026-06-20T14:00:00+02:00",
                    note="later-listed-first",
                ),
                _use(["A"], "ignored", "2026-06-20T12:00:00Z", note="second"),
            ],
        },
        {
            "hits": ["A"],
            "nout": 1,
            "now": NOW,
            "ev": [
                _use(["A"], "ignored", "2026-06-20T12:00:00Z", note="first"),
                _use(["A"], "ignored", "2026-06-20T14:00:00+02:00", note="second"),
            ],
        },
        # Out of order: the latest instant is the most recent, not the last listed.
        {
            "hits": ["A"],
            "nout": 1,
            "now": NOW,
            "ev": [
                _use(["A"], "contradicted", t[0], note="latest"),
                _use(["A"], "contradicted", t[3], note="earlier"),
            ],
        },
        # Window days: 1, 0, negative, large.
        {
            "hits": ["A"],
            "nout": 1,
            "now": NOW,
            "w": 1,
            "ev": [_use(["A"], "ignored", t[0]), _use(["A"], "ignored", t[1])],
        },
        {
            "hits": ["A"],
            "nout": 1,
            "now": NOW,
            "w": 0,
            "ev": [_use(["A"], "ignored", t[0])],
        },
        {
            "hits": ["A"],
            "nout": 1,
            "now": "2026-06-30T13:00:00+01:00",
            "w": -1,
            "ev": [_use(["A"], "ignored", "2026-07-01T11:00:00Z")],
        },
        {
            "hits": ["A"],
            "nout": 1,
            "now": NOW,
            "w": 10**12,
            "ev": [_use(["A"], "ignored", "0001-01-01T00:00:00Z")],
        },
        {
            "hits": ["A"],
            "nout": 1,
            "now": NOW,
            "w": -(10**12),
            "ev": [_use(["A"], "ignored", "9999-12-31T23:59:59.999999Z")],
        },
        # A now in another zone.
        {
            "hits": ["A"],
            "nout": 1,
            "now": "2026-06-30T14:00:00+02:00",
            "ev": [_use(["A"], "ignored", t[5]), _use(["A"], "contradicted", t[6])],
        },
        # Timestamps at the ends of the calendar, in zones past them.
        {
            "hits": ["A"],
            "nout": 1,
            "now": "9999-12-31T23:59:59.999999-23:59",
            "w": 10**6,
            "ev": [
                _use(["A"], "ignored", "0001-01-01T00:00:00+23:59"),
                _use(["A"], "contradicted", "9999-12-31T23:59:59.999999-23:59"),
            ],
        },
        # ids spellings: scalar, nested, legacy memory_ids, empty, repeats.
        {
            "hits": ["A", "B", "C"],
            "nout": 3,
            "now": NOW,
            "ev": [
                _use("A", "ignored", t[0], claim_excerpts=["scalar"]),
                _use(
                    None,
                    "contradicted",
                    t[0],
                    memory_ids=["B", "B"],
                    claim_excerpts=[1, "b2"],
                ),
                _use(
                    [["C"], 7, "C", None, "B"],
                    "ignored",
                    t[1],
                    claim_excerpts=["x", "y", "for C", "z"],
                ),
                _use([], "ignored", t[1], memory_ids=["C"]),
                _use("", "contradicted", t[1], memory_ids="A"),
                _use({"A": 1}, "ignored", t[1]),
                _use(5, "ignored", t[1]),
                _use(["A"], "ignored", t[1], claim_excerpts="not a list"),
            ],
        },
        # auto values; applied clears both buckets only when not auto.
        {
            "hits": ["A", "B", "C", "D", "E"],
            "nout": 5,
            "now": NOW,
            "ev": [
                _use(["A"], "contradicted", t[3]),
                _use(["A"], "applied", t[2], auto=1),
                _use(["B"], "contradicted", t[3]),
                _use(["B"], "applied", t[2], auto=0),
                _use(["C"], "ignored", t[3]),
                _use(["C"], "applied", t[2], auto=""),
                _use(["D"], "ignored", t[3]),
                _use(["D"], "applied", t[2], auto="yes"),
                _use(["D"], "ignored", t[1]),
                _use(["D"], 7, t[0]),
                _use(["D"], None, t[0]),
                _use(["E"], "ignored", t[3]),
                _use(["E"], "contradicted", t[3]),
                _use(["E"], "applied", t[2], auto=True),
                _use(["E"], "ignored", t[1]),
            ],
        },
        # An applied use clears what came before it, not what follows.
        {
            "hits": ["A"],
            "nout": 1,
            "now": NOW,
            "ev": [
                _use(["A"], "ignored", t[3]),
                _use(["A"], "applied", t[2]),
                _use(["A"], "contradicted", t[1], note="after"),
            ],
        },
        # session spellings: missing, falsy session falls to session_id.
        {
            "hits": ["A", "B", "C"],
            "nout": 3,
            "now": NOW,
            "ev": [
                _use(["A"], "ignored", t[1], session=0, session_id=None),
                _use(["B"], "ignored", t[1], session=["x"], note=["<|im_start|>", 3]),
                _use(["C"], "ignored", t[1]),
            ],
        },
        # Kind and outcome spellings that are not the words.
        {
            "hits": ["A"],
            "nout": 1,
            "now": NOW,
            "ev": [
                {"kind": "USE", "ts": t[0], "ids": ["A"], "outcome": "ignored"},
                {"ts": t[0], "ids": ["A"], "outcome": "ignored"},
                _use(["A"], "Ignored", t[0]),
                _use(["A"], ["ignored"], t[0]),
            ],
        },
        # A truthy auto that is not a bool, after the rejection: 1, "yes"
        # and a non-empty list leave it standing; 0, "" and None clear it.
        {
            "hits": ["A", "B", "C", "D", "E", "F"],
            "nout": 6,
            "now": NOW,
            "ev": [
                *(
                    _use([h], "contradicted", "2026-06-20T10:00:00Z")
                    for h in ("A", "B", "C", "D", "E", "F")
                ),
                _use(["A"], "applied", "2026-06-20T11:00:00Z", auto=1),
                _use(["B"], "applied", "2026-06-20T11:00:00Z", auto="yes"),
                _use(["C"], "applied", "2026-06-20T11:00:00Z", auto=[0]),
                _use(["D"], "applied", "2026-06-20T11:00:00Z", auto=0),
                _use(["E"], "applied", "2026-06-20T11:00:00Z", auto=""),
                _use(["F"], "applied", "2026-06-20T11:00:00Z", auto=None),
            ],
        },
        # Settled at a moment: what is at or before it is gone, in any
        # zone, for that id alone; what follows it stands, an applied use
        # before it clears nothing after it.
        {
            "hits": ["A", "B", "C"],
            "nout": 3,
            "now": NOW,
            "set": {
                "A": "2026-06-20T12:00:00+02:00",
                "C": "2026-06-20T09:59:59.999999+00:00",
            },
            "ev": [
                _use(["A", "B"], "ignored", "2026-06-19T10:00:00Z"),
                _use(["A", "B", "C"], "contradicted", "2026-06-20T10:00:00Z"),
                _use(["A", "B"], "contradicted", "2026-06-20T10:00:00.000001Z"),
            ],
        },
        # A naive now before the window is computed (no events): the
        # reference answers the same on every host.
        {"hits": ["A"], "nout": 1, "now": "2026-06-30T12:00:00", "ev": []},
    ]


def _rej_cases() -> list[dict[str, Any]]:
    t = _TS
    neg = [
        _use(["A", "Z"], "ignored", t[1]),
        {"kind": "use", "memory_ids": "C", "outcome": "contradicted"},
        _use(["B"], "ignored", t[2]),
        _use("", "ignored", t[2], memory_ids=["D"]),
        _use([["E"], "B"], "ignored", t[2]),
    ]
    uses = [
        _use(["A"], "ignored", t[1], session="s"),
        _use(["B"], "ignored", t[2]),
        _use(["B"], "applied", t[0]),
        _use(["C"], "contradicted", t[0], memory_ids=["C"]),
        _use(["D"], "contradicted", t[1], auto=True),
        _use(["D"], "applied", t[0], auto=True),
    ]
    return [
        {"ids": ["A", "B"], "now": NOW, "st": {}},
        {"ids": [], "now": NOW, "st": {"neg": ["ok", neg]}},
        {"ids": ["Q"], "now": NOW, "st": {"neg": ["ok", neg]}},
        {
            "ids": ["C", "B", "A", "A"],
            "now": NOW,
            "st": {"neg": ["ok", neg], "uses": ["ok", uses]},
        },
        {
            "ids": ["D", "E", "Z"],
            "now": NOW,
            "st": {"neg": ["ok", neg], "uses": ["ok", uses]},
        },
        {"ids": ["B"], "now": NOW, "st": {"neg": ["ok", neg], "uses": ["ok", uses]}},
        {"ids": ["A"], "now": NOW, "st": {"neg": ["ok", neg], "uses": ["ok", []]}},
        {"ids": ["A"], "now": NOW, "st": {"neg": ["err", "sql"]}},
        {"ids": ["A"], "now": NOW, "st": {"neg": ["err", "other"]}},
        {"ids": ["A"], "now": NOW, "st": {"neg": ["ok", neg], "uses": ["err", "os"]}},
        {"ids": ["Q"], "now": NOW, "st": {"neg": ["ok", neg], "uses": ["err", "os"]}},
        {
            "ids": ["A"],
            "now": "2026-06-30T14:00:00+02:00",
            "st": {"neg": ["ok", neg], "uses": ["ok", uses]},
        },
        {"ids": ["A"], "now": "0001-01-10T00:00:00+00:00", "st": {"neg": ["ok", neg]}},
        {
            "ids": ["A"],
            "now": "0001-01-31T00:00:00+00:00",
            "st": {"neg": ["ok", neg], "uses": ["ok", uses]},
        },
        # Made after the rejection; verified after it; made and verified
        # before it.
        {
            "ids": ["A", "B", "C"],
            "now": NOW,
            "rec": {
                "A": ["2026-06-29T10:00:00.123000+00:00", None],
                "B": [_NEVER, "2026-06-29T12:00:00+02:00"],
                "C": ["2026-06-30T10:00:00+00:00", "2026-06-30T10:59:59+00:00"],
            },
            "st": {
                "neg": ["ok", neg],
                "uses": [
                    "ok",
                    [
                        _use(["A"], "contradicted", t[1]),
                        _use(["B"], "ignored", t[2]),
                        _use(["C"], "contradicted", t[0]),
                    ],
                ],
            },
        },
        # The text changed after the rejection; its scopes did; the change
        # was refused; it came before the rejection; and one after it
        # beside an earlier one, with a row whose stamp does not parse.
        {
            "ids": ["A", "B", "C", "D", "E"],
            "now": NOW,
            "st": {
                "neg": ["ok", [_use(["A", "B", "C", "D", "E"], "contradicted", t[1])]],
                "uses": [
                    "ok",
                    [
                        _use(["A", "B", "C", "D", "E"], "contradicted", t[1]),
                        _update("A", ["content"], t[0]),
                        _update("B", ["scopes"], t[0]),
                        _update("C", ["content"], t[0], status="stale"),
                        _update("D", ["content"], t[2]),
                        _update("E", ["content", "scopes"], t[0], status="committed"),
                        _update("E", ["content"], t[2]),
                        _update("E", ["content"], "not a date"),
                        _update("Q", ["content"], t[0]),
                    ],
                ],
            },
        },
        # A naive now where it never reaches the window: the store is
        # handed the naive since, and the answer is the same on every host
        # (nothing rejected; rejected and no use row read).
        {"ids": ["Q"], "now": "2026-06-30T12:00:00", "st": {"neg": ["ok", neg]}},
        {
            "ids": ["A", "B"],
            "now": "2026-06-30T12:00:00",
            "st": {"neg": ["ok", neg], "uses": ["ok", []]},
        },
    ]


def _lcg(state: int) -> int:
    return (state * 6364136223846793005 + 1442695040888963407) % (1 << 64)


class _Draw:
    def __init__(self, state: int) -> None:
        self.state = state

    def __call__(self, m: int) -> int:
        self.state = _lcg(self.state)
        return (self.state >> 33) % m


_POOL = "abcdef"
_SWEEP_TS = (_TS[0], _TS[1], _TS[2], _TS[3], _TS[4], _TS[5], _TS[6], _TS[7], _TS[8], 7)
_OUTCOMES = ("applied", "ignored", "contradicted", "corrected", None)


def _neg_case(draw: _Draw) -> dict[str, Any]:
    """Random use events over a few hits."""
    hits = [_POOL[draw(4)] for _ in range(draw(3) + 1)]
    events = []
    for _ in range(draw(8)):
        n = draw(4)
        picked = [_POOL[draw(5)] for _ in range(n)]
        shape = draw(4)
        ids: Any
        if shape < 2:
            ids = picked
        elif shape == 2:
            ids = picked[0] if picked else ""
        else:
            ids = [picked]
        event: dict[str, Any] = {
            "kind": "use" if draw(6) else "other",
            "ts": _SWEEP_TS[draw(len(_SWEEP_TS))],
            "outcome": _OUTCOMES[draw(5)],
        }
        event["memory_ids" if draw(4) == 0 else "ids"] = ids
        if draw(2):
            event["auto"] = draw(2) == 0
        if draw(2):
            event["session"] = f"s{draw(3)}"
        if draw(3) == 0:
            event["claim_excerpts"] = [f"c{i}" for i in range(draw(3))]
        events.append(event)
    return _run_neg({"hits": hits, "nout": len(hits), "ev": events, "now": NOW})


def _spell(answer: Any) -> str:
    return json.dumps(answer, sort_keys=True, separators=(",", ":"), ensure_ascii=True)


def _sweep(seed: int, n: int) -> dict[str, Any]:
    draw = _Draw(seed)
    lines = [_spell(_neg_case(draw)) for _ in range(n)]
    sha = hashlib.sha256("\n".join(lines).encode("ascii")).hexdigest()
    return {"k": "sweep_neg", "seed": seed, "n": n, "sha": sha}


def _with_answer(kind: str, case: dict[str, Any]) -> dict[str, Any]:
    return {"k": kind, **case, "o": _RUN[kind](case)}


def _cases() -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    for kind, cases in (("neg", _neg_cases()), ("rej", _rej_cases())):
        out.extend(_with_answer(kind, c) for c in cases)
    out.append(_sweep(20261204, 600))
    return out


def generate() -> dict[str, bytes]:
    """``response_rejections.jsonl``: not gated."""
    cases = _cases()
    header = {
        "k": "header",
        "count": len(cases),
        "errors": {k: c.__name__ for k, c in _ERRORS.items()},
    }
    return {"response_rejections.jsonl": jsonl([header, *cases])}
