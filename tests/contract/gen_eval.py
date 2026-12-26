"""Fixtures: the eval report's computation and the threshold sweep, units
eval-1 and eval-2a of ``eval.py`` (``eval.jsonl``, ``eval_unicode.jsonl``),
and the admin-recorded classification, the tool usage and the report
document, unit eval-3 (``eval_usage.jsonl``, described where
`generate_usage` is written).

The native build reads them in ``native/crates/bettermemory-core/src/eval.rs``
and ``src/eval/sweep.rs``. This pins it to `eval.compute_eval` (with
`_eval_report`) and to `eval.compute_threshold_sweep` (with
`_buffer_sweep_misses`, `_resolve_sweep_buffer`, `_sweep_rows` and
`ThresholdSweepReport.to_dict`).

The first line is a header: ``count``, the rows that follow it before the
draws; ``memories``, the table a row's records are taken from (``[id,
scopes, body, category]``, each a `Memory` built with ``model_construct``,
since the computation reads only those four fields); ``logs``, the logs
rows name instead of holding (``full`` and ``mix``); ``bases``, the
reports rows are written against, each the answer of its case in
`_BASE_CASES` (``empty``: no log; ``full``: the full log under the
defaults `case` gives; ``sweep``: the sweep of no log).

An event is JSON as the log holds it, but for an `int` outside the signed
64-bit range, written ``{"$i": decimal}``. A datetime is its `isoformat`
text, naive when it has no offset. A bound is null, ``{"span":
microseconds}`` (a `timedelta`) or ``{"at": isoformat}``.

Every row names its ``base``.

- ``k`` ``eval``: ``name``; ``events`` (a log, or a name in ``logs``);
  ``now``; ``since`` and ``until``,
  bounds; ``scope``; ``min``, ``limit`` and ``ratio`` (the floor, the
  silent-miss limit and the ratio threshold, the last as its `repr`);
  ``tomb``, the tombstoned ids or null; ``mems``, the positions in the
  table of the records passed, in order (all of them when the key is
  absent). The answer is ``x``, the class of the exception
  `compute_eval` raised, or ``r`` and ``sha256``: ``r`` is the report's
  `to_dict` written as its difference from its base (`diff`), and
  ``sha256`` is the SHA-256 of ``json.dumps(to_dict())``, which pins the
  rest: every byte, the key order and the spelling of each float.
- ``k`` ``sweep``: ``name``; ``events``; ``now``; ``since``, a span in
  microseconds or null; ``rules``, null or ``[[name, rule], ...]``, the
  dict passed, each rule named by its key in `THRESHOLD_RULES` or
  `WIDENING_RULES`. The answer is ``x``, or ``r`` and ``sha256`` as
  above.

The last line of ``eval.jsonl`` is the draws: ``eval`` and ``sweep``,
each ``[seed, count, sha256]``: ``count`` cases drawn from ``seed`` by
`draw_eval` or `draw_sweep`, and the SHA-256 of each answer's line in
turn (``json.dumps(to_dict())``, or ``json.dumps({"x": class})``, and a
newline).

``eval.jsonl`` is not gated: its scopes, bodies, excerpts and ids are
ASCII, and its stamps are forms every release from 3.11 reads alike (none
with an offset of seconds or a fraction). ``eval_unicode.jsonl`` holds
what reads the Unicode database through the walk and the cold rows:
excerpts whose `str.strip` meets whitespace past ASCII, and bodies whose
`first_summary_line` strips it.
"""

from __future__ import annotations

import hashlib
import json
from datetime import datetime, timedelta, timezone
from typing import Any

from bettermemory import eval as ev
from bettermemory.eval_model import THRESHOLD_RULES, WIDENING_RULES
from bettermemory.models import Category, Confidence, Memory, Source

from ._common import jsonl

_MASK = (1 << 64) - 1
EVAL_SEED = 20261128
EVAL_COUNT = 600
SWEEP_SEED = 20261129
SWEEP_COUNT = 1500

NOW = "2026-10-20T00:00:00+00:00"
NAIVE_NOW = "2026-10-20T00:00:00"
RULES = {**THRESHOLD_RULES, **WIDENING_RULES}


class _Draw:
    """`nxt` steps x = x * 6364136223846793005 + 1442695040888963407 mod
    2**64 and gives x >> 33; `pick(n)` is `nxt() % n`."""

    def __init__(self, seed: int) -> None:
        self.x = seed

    def nxt(self) -> int:
        self.x = (self.x * 6364136223846793005 + 1442695040888963407) & _MASK
        return self.x >> 33

    def pick(self, n: int) -> int:
        return self.nxt() % n


# ---------------------------------------------------------------------------
# reading a row's arguments
# ---------------------------------------------------------------------------

Mem = tuple[str, list[str], str, str | None]
_CREATED = datetime(2026, 10, 1, tzinfo=timezone.utc)


def memory(m: Mem) -> Memory:
    mid, scopes, body, category = m
    return Memory.model_construct(
        id=mid,
        created=_CREATED,
        updated=_CREATED,
        scopes=list(scopes),
        confidence=Confidence.HIGH,
        source=Source.INFERRED,
        body=body,
        category=None if category is None else Category(category),
    )


def _dt(text: str) -> datetime:
    return datetime.fromisoformat(text)


def _bound(spec: dict[str, Any] | None) -> timedelta | datetime | None:
    if spec is None:
        return None
    if "span" in spec:
        return timedelta(microseconds=spec["span"])
    return _dt(spec["at"])


def enc(value: Any) -> Any:
    """A value as a row writes it: an `int` outside 64 bits as ``{"$i": ...}``."""
    if isinstance(value, bool) or value is None or isinstance(value, (str, float)):
        return value
    if isinstance(value, int):
        return value if -(1 << 63) <= value < (1 << 63) else {"$i": str(value)}
    if isinstance(value, list):
        return [enc(v) for v in value]
    return {k: enc(v) for k, v in value.items()}


# ---------------------------------------------------------------------------
# answers
# ---------------------------------------------------------------------------


def _same(a: Any, b: Any) -> bool:
    """Equal as JSON text, so 0, 0.0 and False are three values."""
    return json.dumps(a, sort_keys=True) == json.dumps(b, sort_keys=True)


_SAME = object()


def _delta(value: Any, base: Any) -> Any:
    """What of `value` differs from `base`, or `_SAME`. Two dicts: each key
    of `value` whose value differs, as its own difference (a key `base`
    lacks, whole), and under ``"-"`` the keys of `base` that `value`
    lacks, sorted. Two lists of one length that differ: each item's difference,
    ``{}`` for an equal item. Anything else: `value` whole."""
    if isinstance(value, dict) and isinstance(base, dict):
        out: dict[str, Any] = {}
        for key, v in value.items():
            if key not in base:
                out[key] = v
                continue
            d = _delta(v, base[key])
            if d is not _SAME:
                out[key] = d
        gone = sorted(key for key in base if key not in value)
        if gone:
            out["-"] = gone
        return out if out else _SAME
    if _same(value, base):
        return _SAME
    if isinstance(value, list) and isinstance(base, list) and len(value) == len(base):
        items = [_delta(v, b) for v, b in zip(value, base)]
        return [{} if d is _SAME else d for d in items]
    return value


def diff(value: dict[str, Any], base: dict[str, Any]) -> dict[str, Any]:
    """`value` written as its difference from `base` (`_delta`), ``{}``
    when they are equal."""
    d = _delta(value, base)
    return {} if d is _SAME else d


def _sha(text: str) -> str:
    return hashlib.sha256(text.encode("ascii")).hexdigest()


def _events(c: dict[str, Any]) -> list[Any]:
    """A case's log: its own, or the header's log of that name."""
    events = c["events"]
    return LOGS[events] if isinstance(events, str) else events


def eval_report(c: dict[str, Any], table: list[Mem]) -> Any:
    """`compute_eval` of a case: the report or the exception's class."""
    picked = c.get("mems", range(len(table)))
    tomb = c["tomb"]
    try:
        return ev.compute_eval(
            [memory(table[i]) for i in picked],
            _events(c),
            now=_dt(c["now"]),
            since=_bound(c["since"]),
            until=_bound(c["until"]),
            scope=c["scope"],
            endorsement_min_retrievals=c["min"],
            silent_miss_limit=c["limit"],
            tombstoned_ids=None if tomb is None else set(tomb),
            cold_endorsement_ratio_threshold=float(c["ratio"]),
        ).to_dict()
    except Exception as exc:  # the class is the answer
        return {"x": type(exc).__name__}


def sweep_report(c: dict[str, Any]) -> Any:
    """`compute_threshold_sweep` of a case: the report or the class."""
    rules = c["rules"]
    since = c["since"]
    try:
        return ev.compute_threshold_sweep(
            _events(c),
            rules=None if rules is None else {n: RULES[r] for n, r in rules},
            since=None if since is None else timedelta(microseconds=since),
            now=_dt(c["now"]),
        ).to_dict()
    except Exception as exc:  # the class is the answer
        return {"x": type(exc).__name__}


def _answer(got: Any, base: dict[str, Any]) -> dict[str, Any]:
    if "x" in got:
        return {"x": got["x"]}
    return {"r": diff(got, base), "sha256": _sha(json.dumps(got))}


# ---------------------------------------------------------------------------
# the eval cases
# ---------------------------------------------------------------------------

MEMORIES: list[Mem] = [
    ("a", ["global"], "Alpha holds. More text.", "fact"),
    ("b", ["repo:x"], "Beta is ambient.", "ambient"),
    ("c", ["global", "repo:y"], "Gamma has no category", None),
    ("d", ["repo:x"], "Delta's first record.", "fact"),
    ("d", ["global"], "Delta's second record wins.", "user-inference"),
    ("e", [], "Epsilon has no scope.", "fact"),
]

DAY = 86_400_000_000


def T(day: int, hour: int = 0) -> str:
    return f"2026-10-{day:02d}T{hour:02d}:00:00Z"


HOOK = {"kind": "turn_audited", "triggered_from": "stop_hook", "ts": T(1)}


def search(day: int, ids: list[Any], kind: str = "search") -> dict[str, Any]:
    return {"kind": kind, "returned": ids, "ts": T(day)}


def use(day: int, ids: list[Any], **fields: Any) -> dict[str, Any]:
    return {"kind": "use", "outcome": "applied", "ids": ids, "ts": T(day), **fields}


def audit(day: int, **fields: Any) -> dict[str, Any]:
    return {"kind": "turn_audited", "ts": T(day), **fields}


def miss(day: int, event_id: str, top: Any = "a", **fields: Any) -> dict[str, Any]:
    ev_: dict[str, Any] = {
        "kind": "search_miss",
        "ts": T(day),
        "session_id": "s1",
        "event_id": event_id,
        "recent_retrieval_count": 0,
    }
    if top is not None:
        ev_["top_hits"] = [{"id": top, "relevance": "high", "score": 60}]
    ev_.update(fields)
    return ev_


def cutoff(day: int, at: str) -> dict[str, Any]:
    return {"kind": "silent_miss_cutoff", "ts": T(day), "cutoff_ts": at}


def issued(day: int, review_id: str, **fields: Any) -> dict[str, Any]:
    return {
        "kind": "review_issued",
        "review_id": review_id,
        "ts": T(day),
        "client": "cli",
        "model": "m1",
        "response_chars": 120,
        **fields,
    }


def write(day: int, review_id: str, minute: int = 5) -> dict[str, Any]:
    return {
        "kind": "write",
        "review_id": review_id,
        "ts": f"2026-10-{day:02d}T00:{minute:02d}:00Z",
        "status": "committed",
    }


FULL = [
    dict(HOOK),
    search(2, ["a", "b", "c", "d", "z"]),
    search(3, ["a", "d"]),
    search(4, ["a"], kind="list"),
    {"kind": "show", "id": "c", "ts": T(4)},
    use(5, ["a", "c"], claim_excerpts=["it holds", ""]),
    use(6, ["a"], attribution="hook", claim_excerpts=["x"]),
    use(7, ["d", "b"], auto=True),
    audit(8, client_model="m1", threshold_rule="v1_top1_high"),
    audit(9, client_model="m2", verdict="no_signal"),
    audit(9, repeat=True),
    miss(10, "e1", client_model="m1"),
    miss(11, "e2", top="c", threshold_rule="v2_top1_high_score_50"),
    {"kind": "miss_ack", "event_id": "e1", "ts": T(12)},
    miss(13, "e3", top=None, top_hit_ids=["b"]),
    issued(14, "r1"),
    write(14, "r1"),
]

_EVAL: list[dict[str, Any]] = []


def case(
    name: str,
    events: list[Any] | str,
    *,
    now: str = NOW,
    since: dict[str, Any] | None = None,
    until: dict[str, Any] | None = None,
    scope: str | None = None,
    floor: int = 1,
    limit: int = 20,
    tomb: list[str] | None = None,
    ratio: str = "0.0",
    mems: list[int] | None = None,
    base: str | None = None,
) -> None:
    if base is None:
        base = "full" if events == "full" else "empty"
    c: dict[str, Any] = {
        "k": "eval",
        "name": name,
        "base": base,
        "events": events,
        "now": now,
        "since": since,
        "until": until,
        "scope": scope,
        "min": floor,
        "limit": limit,
        "tomb": tomb,
        "ratio": ratio,
    }
    if mems is not None:
        c["mems"] = mems
    _EVAL.append(c)


def span(us: int) -> dict[str, Any]:
    return {"span": us}


def at(text: str) -> dict[str, Any]:
    return {"at": text}


def _eval_cases() -> None:
    case("an empty log", [], floor=30)
    case(
        "values that are not dicts are skipped",
        [None, 3, "x", [1], 2.5, True, {"kind": "show", "id": "a", "ts": T(5)}],
    )
    case("a full log without a window", "full")
    case("since as a span", "full", since=span(10 * DAY))
    case("since as a datetime", "full", since=at("2026-10-05T00:00:00+00:00"))
    case("until as a span", "full", until=span(12 * DAY))
    case("until as a datetime", "full", until=at("2026-10-09T12:00:00+02:00"))
    case(
        "a window of both bounds",
        "full",
        since=at("2026-10-03T00:00:00Z"),
        until=span(8 * DAY),
    )
    case(
        "a window that ends before it starts",
        "full",
        since=span(2 * DAY),
        until=span(5 * DAY),
    )
    case(
        "a since later than now gives a negative window",
        [],
        since=at("2026-10-21T00:00:00+00:00"),
    )
    case("window_seconds truncates toward zero", [], since=span(1_500_000))
    case(
        "a negative window_seconds truncates toward zero",
        [],
        since=span(0),
        until=span(1_500_001),
    )
    case(
        "window_seconds past 2**53 microseconds rounds as total_seconds",
        [],
        now="9000-01-01T00:00:00+00:00",
        since=at("0001-01-01T00:00:00.000001+00:00"),
    )
    case("scope global", "full", scope="global")
    case("scope repo:x", "full", scope="repo:x")
    case("a scope no record has", "full", scope="nowhere")
    case(
        "the later of two records with one id wins",
        "full",
        scope="global",
        mems=[0, 2, 3, 4],
    )
    case(
        "the other order of the two records",
        "full",
        scope="global",
        mems=[0, 2, 4, 3],
    )
    case("no records: the scope admits nothing", "full", scope="global", mems=[])
    case("the floor at zero reads one", "full", floor=0)
    case("a negative floor reads one", "full", floor=-5)
    case("a floor of two", "full", floor=2)
    case("a floor above every count", "full", floor=30)
    for ratio in ["-1.0", "0.5", "2.0", "nan", "inf", "-0.0"]:
        case(f"the ratio threshold {ratio}", "full", ratio=ratio)
    case(
        "a log with no hook telemetry suppresses the cold rows",
        [
            e
            for e in FULL
            if e.get("triggered_from") != "stop_hook" and e.get("attribution") != "hook"
        ],
        base="full",
    )
    case(
        "markers outside the window still apply",
        [
            dict(HOOK),
            audit(15),
            miss(15, "e4"),
            miss(16, "e5"),
            audit(14),
            cutoff(2, "2026-10-15T12:00:00Z"),
            {"kind": "miss_ack", "event_id": "e5", "ts": T(2)},
        ],
        since=span(7 * DAY),
    )
    case(
        "tombstoned top hits leave the numerator",
        "full",
        tomb=["a", "c"],
    )
    case("an empty tombstone set", "full", tomb=[])
    for limit in [0, 1, -1]:
        case(f"the silent-miss limit {limit}", "full", limit=limit)
    case(
        "models in by_model, first seen first",
        [
            audit(5, client_model="m2"),
            audit(5, client_model="m1", verdict="no_signal"),
            miss(6, "e6", client_model="m2"),
            audit(6, client_model=""),
            audit(7, client_model=3),
        ],
    )
    case(
        "review chains inside and outside the window",
        [
            issued(3, "r0"),
            write(3, "r0"),
            issued(14, "r1"),
            write(14, "r1", minute=45),
            issued(16, "r2", session="s1"),
            {
                "kind": "review_grade",
                "review_id": "r1",
                "ts": T(18),
                "sample_ts": T(14),
                "right_answers": True,
                "right_action": False,
            },
        ],
        since=at("2026-10-10T00:00:00Z"),
    )
    case(
        "surface rows with the rule split",
        [
            dict(HOOK),
            {
                "kind": "session_brief",
                "session": "c1",
                "ids": ["a", "c"],
                "triggered_from": "session_hook",
                "ts": T(5),
            },
            {
                "kind": "prompt_recall",
                "session": "c1",
                "shown_ids": ["a"],
                "rule": "rs-v9",
                "rc3_admitted": ["a", "d"],
                "triggered_from": "prompt_hook",
                "ts": T(6),
            },
            {
                "kind": "prompt_recall",
                "session": "c1",
                "shown_ids": ["c"],
                "rule": "rs-v4",
                "triggered_from": "prompt_hook",
                "ts": T(7),
            },
            {**use(8, ["a"], claim_excerpts=["x"]), "session": "c1"},
            {
                "kind": "prompt_recall",
                "session": "c1",
                "shown_ids": ["a"],
                "rule": "rs-v9",
                "ts": T(1),
            },
        ],
        since=at("2026-10-03T00:00:00Z"),
    )
    # A naive `now` meets an aware value only where the reference compares
    # them: the window, an unanswered review chain, or `min(now, until +
    # 30 minutes)`.
    case("a naive now over an empty log", [], now=NAIVE_NOW)
    case(
        "a naive now with an answered chain",
        [issued(3, "r0"), write(3, "r0")],
        now=NAIVE_NOW,
    )
    case(
        "a naive now with an unanswered chain raises",
        [issued(3, "r0")],
        now=NAIVE_NOW,
    )
    # The deadline loop walks the chains in the order their first rows were
    # met and stops at the first one left unanswered: TypeError there, before
    # the later chain's deadline leaves the calendar.
    case(
        "a naive now raises at the first unanswered chain, not a later deadline",
        [
            {"kind": "review_issued", "review_id": "r1", "ts": T(6)},
            {"kind": "review_issued", "review_id": "r3", "ts": "9999-12-31T23:45:00Z"},
        ],
        now=NAIVE_NOW,
    )
    case(
        "a naive now with an aware until raises at judged_through",
        [issued(3, "r0"), write(3, "r0")],
        now=NAIVE_NOW,
        until=at("2026-10-10T00:00:00Z"),
    )
    case(
        "a naive now with a span and no readable stamp",
        [{"kind": "show", "id": "a", "ts": "bad"}, {"kind": "search"}],
        now=NAIVE_NOW,
        since=span(DAY),
        until=span(0),
    )
    case(
        "a naive now with a span and a readable stamp raises in the walk",
        [{"kind": "show", "id": "a", "ts": T(19)}],
        now=NAIVE_NOW,
        since=span(DAY),
    )
    case(
        "an aware since against a naive now raises at window_seconds",
        [],
        now=NAIVE_NOW,
        since=at("2026-10-10T00:00:00Z"),
    )
    case(
        "a naive until against an aware now raises at judged_through",
        [{"kind": "show", "id": "a"}],
        until=at("2026-10-10T00:00:00"),
    )
    case(
        "a naive since and until with no readable stamp",
        [{"kind": "show", "id": "a"}],
        since=at("2026-10-10T00:00:00"),
        until=at("2026-10-12T00:00:00"),
    )
    case(
        "an aware since and a naive until raise at window_seconds",
        [{"kind": "show", "id": "a", "ts": T(2)}],
        since=at("2026-10-10T00:00:00Z"),
        until=at("2026-10-12T00:00:00"),
    )
    case(
        "a span past the calendar raises OverflowError",
        [],
        since=span(999_999_999 * DAY),
    )
    case(
        "an until whose answer window leaves the calendar",
        [],
        now="9999-12-31T23:59:00+00:00",
        until=span(0),
    )


# ---------------------------------------------------------------------------
# the sweep cases
# ---------------------------------------------------------------------------

HIGH = {"id": "a", "relevance": "high", "score": 80}
HIGH_LOW = {"id": "b", "relevance": "high", "score": 30}
MEDIUM = {"id": "c", "relevance": "medium", "relevance_v2": "high", "score": 90}


def sm(hits: Any = None, ts: Any = None, **fields: Any) -> dict[str, Any]:
    out: dict[str, Any] = {"kind": "search_miss", "ts": T(5) if ts is None else ts}
    if hits is not None:
        out["top_hits"] = hits
    out.update(fields)
    return out


_SWEEP: list[dict[str, Any]] = []


def sweep_case(
    name: str,
    events: list[Any] | str,
    *,
    now: str = NOW,
    since: int | None = None,
    rules: list[list[str]] | None = None,
) -> None:
    _SWEEP.append(
        {
            "k": "sweep",
            "name": name,
            "base": "sweep",
            "events": events,
            "now": now,
            "since": since,
            "rules": rules,
        }
    )


MIX = [
    sm([HIGH]),
    sm([HIGH, {"score": 30}]),
    sm([HIGH, {"score": 50}]),
    sm([HIGH_LOW]),
    sm([MEDIUM]),
    sm([HIGH], recent_retrieval_count=2),
    sm([]),
]


def _sweep_cases() -> None:
    sweep_case("no events", [])
    sweep_case(
        "values that are not dicts are skipped before they are counted",
        [None, 1, "x", [sm([HIGH])], sm([HIGH])],
    )
    sweep_case("the bundled rules over a mix of misses", "mix")
    sweep_case(
        "events_in_window: every dict without a cutoff",
        [{"kind": "other"}, {"kind": "show", "ts": "bad"}, sm([HIGH], ts=T(1))],
    )
    sweep_case(
        "events_in_window: readable stamps at or after the cutoff",
        [
            {"kind": "other"},
            {"kind": "show", "ts": "bad"},
            {"kind": "show", "ts": 5},
            {"kind": "other", "ts": "2026-10-13T00:00:00+00:00"},
            {"kind": "other", "ts": "2026-10-12T23:59:59.999999Z"},
            sm([HIGH], ts=T(1)),
            sm([HIGH], ts=T(14)),
            sm([HIGH], ts="bad"),
            sm([HIGH], ts=None) | {"ts": None},
        ],
        since=7 * DAY,
    )
    sweep_case(
        "legacy rows",
        [
            sm(None, top_hit_ids=["a"]),
            sm(None, top_hit_ids="a"),
            sm(None),
            sm("junk", top_hit_ids=[]),
            sm({"0": HIGH}, top_hit_ids=["a"]),
            sm({"0": HIGH}),
            sm([HIGH]),
        ],
    )
    sweep_case(
        "a first or second hit that is not a dict is a legacy row",
        [
            sm(["junk"]),
            sm([HIGH, "junk"]),
            sm([HIGH, None]),
            sm([None, HIGH]),
            sm([HIGH, HIGH, "junk"]),
            sm([{}]),
        ],
    )
    sweep_case(
        "recent counts",
        [
            sm([HIGH], recent_retrieval_count=v)
            for v in [
                True,
                False,
                -1,
                0,
                3,
                1 << 63,
                1 << 70,
                -(1 << 63) - 1,
                -(1 << 70),
                "1",
                1.0,
                -1.0,
                None,
                [1],
            ]
        ],
    )
    sweep_case(
        "the latest cutoff wins, and only when strictly later",
        [
            sm([HIGH], ts=T(3)),
            {"kind": "silent_miss_cutoff", "cutoff_ts": "2026-10-04T00:00:00Z"},
            sm([HIGH], ts=T(4)),
            {"kind": "silent_miss_cutoff", "cutoff_ts": "2026-10-02T00:00:00Z"},
            {"kind": "silent_miss_cutoff", "cutoff_ts": "2026-10-04T02:00:00+02:00"},
            {"kind": "silent_miss_cutoff", "cutoff_ts": "bad"},
            {"kind": "silent_miss_cutoff", "cutoff_ts": 7},
            {"kind": "silent_miss_cutoff"},
            sm([HIGH], ts=T(5)),
            sm(None, ts=T(3), top_hit_ids=["a"]),
            sm(None, ts=T(5), top_hit_ids=["a"]),
            sm([HIGH], ts="bad"),
            sm(["junk"], ts="bad"),
        ],
    )
    sweep_case(
        "a cutoff in the future drops every row",
        [sm([HIGH]), sm(None, top_hit_ids=["a"]), cutoff(1, "2030-01-01T00:00:00Z")],
    )
    sweep_case(
        "a cutoff marker outside the window still applies",
        [cutoff(1, "2026-10-15T00:00:00Z"), sm([HIGH], ts=T(14)), sm([HIGH], ts=T(16))],
        since=7 * DAY,
    )
    sweep_case(
        "miss_ack is not honoured",
        [
            sm([HIGH], event_id="e1"),
            {"kind": "miss_ack", "event_id": "e1", "ts": T(6)},
            sm([HIGH], event_id="e2"),
        ],
    )
    sweep_case(
        "a stamp that does not parse is kept without a cutoff",
        [sm([HIGH], ts="bad"), sm([HIGH], ts=12), sm(None, ts="bad", top_hit_ids=[])],
    )
    sweep_case(
        "a stamp that does not parse is dropped under a window",
        [sm([HIGH], ts="bad"), sm([HIGH])],
        since=30 * DAY,
    )
    sweep_case("rules None is every bundled rule", "mix", rules=None)
    sweep_case("an empty rules dict is every bundled rule", "mix", rules=[])
    sweep_case(
        "rules without v1: delta_pct None",
        "mix",
        rules=[
            ["v3_top1_high_dominant", "v3_top1_high_dominant"],
            ["v2", "v2_top1_high_score_50"],
        ],
    )
    sweep_case(
        "ties in would_flag sorted by name, v1 first",
        [sm([HIGH]), sm([HIGH_LOW])],
        rules=[
            ["zeta", "v1_top1_high"],
            ["beta", "v2_top1_high_score_50"],
            ["alpha", "v3_top1_high_dominant"],
            ["gamma", "v4_top1_high_strict_combined"],
            ["v1_top1_high", "v2_top1_high_score_50"],
        ],
    )
    sweep_case(
        "the widening rules in the sweep",
        "mix",
        rules=[
            ["w1_top1_v2_high", "w1_top1_v2_high"],
            ["w2", "w2_top1_v2_high_from_medium"],
            ["v1_top1_high", "v1_top1_high"],
        ],
    )
    sweep_case("a span of zero is a cutoff at now", [sm([HIGH], ts=NOW)], since=0)
    sweep_case("a negative span puts the cutoff ahead of now", [sm([HIGH])], since=-DAY)
    sweep_case("window_seconds truncates toward zero", [], since=1_500_000)
    sweep_case("a negative window_seconds truncates toward zero", [], since=-1_500_000)
    sweep_case(
        "a span past the calendar raises OverflowError",
        [sm([HIGH])],
        since=999_999_999 * DAY,
    )
    sweep_case(
        "a naive now with a span and a readable stamp raises",
        [{"kind": "other", "ts": "bad"}, sm([HIGH])],
        now=NAIVE_NOW,
        since=DAY,
    )
    sweep_case(
        "a naive now with a span and no readable stamp",
        [{"kind": "other", "ts": "bad"}, sm([HIGH], ts=None) | {"ts": None}],
        now=NAIVE_NOW,
        since=DAY,
    )
    sweep_case("a naive now without a span", [sm([HIGH])], now=NAIVE_NOW)
    sweep_case(
        "scores the rules read as numbers",
        [
            sm([{"relevance": "high", "score": True}]),
            sm([{"relevance": "high", "score": 1 << 70}]),
            sm([{"relevance": "high", "score": 50}, {"score": 25}]),
            sm([{"relevance": "high", "score": 50.0}, {"score": 25.000001}]),
            sm([{"relevance": "high", "score": "90"}]),
            sm([{"relevance": "high", "score": 60}, {"score": -1}]),
            sm([{"relevance": "high", "score": 60}, {"score": False}]),
        ],
    )


# ---------------------------------------------------------------------------
# the draws
# ---------------------------------------------------------------------------

D_IDS = ["a", "b", "c", "d", "z"]
D_STAMPS = [
    "2026-10-02T00:00:00Z",
    "2026-10-06T12:00:00+00:00",
    "2026-10-09T01:00:00+02:00",
    "2026-10-12T00:00:00",
    "2026-10-16T00:00:00.500000Z",
    "bad",
]
D_KINDS = [
    "search",
    "list",
    "show",
    "use",
    "use",
    "turn_audited",
    "search_miss",
    "silent_miss_cutoff",
    "miss_ack",
    "review_issued",
    "write",
    "session_brief",
    "prompt_recall",
    "other",
]
D_NOWS = [NOW, NOW, NOW, "2026-10-14T00:00:00+02:00", NAIVE_NOW]
D_BOUNDS: list[dict[str, Any] | None] = [
    None,
    None,
    span(5 * DAY),
    span(12 * DAY),
    at("2026-10-08T00:00:00Z"),
    span(0),
]
D_SCOPES = [None, None, "global", "repo:x", "nowhere"]
D_MINS = [-1, 0, 1, 2, 30]
D_LIMITS = [-1, 0, 1, 20]
D_TOMBS: list[list[str] | None] = [None, [], ["a"], ["a", "c"]]
D_RATIOS = ["0.0", "0.5", "1.0", "-1.0", "nan", "2.0"]
D_ACKS = ["e0", "e1", "e2", ""]
D_RECENTS: list[Any] = [0, 0, 1, True, -1, "2"]


def _hit(d: _Draw) -> Any:
    r = d.pick(8)
    if r == 0:
        return "junk"
    hit: dict[str, Any] = {"id": D_IDS[d.pick(5)]}
    hit["relevance"] = ["high", "high", "medium", "low"][d.pick(4)]
    if d.pick(3):
        hit["relevance_v2"] = ["high", "medium"][d.pick(2)]
    s = d.pick(5)
    if s < 4:
        hit["score"] = [10, 50, 80, 25.5][s]
    return hit


def draw_event(d: _Draw, miss: bool = False) -> Any:
    """One event of the draws; the native test draws it by the same steps.
    With `miss`, half the dicts are `search_miss` rows."""
    if d.pick(25) == 0:
        return [None, "s", 3, [1]][d.pick(4)]
    kind = "search_miss" if miss and d.pick(2) else D_KINDS[d.pick(len(D_KINDS))]
    ev_: dict[str, Any] = {"kind": kind}
    s = d.pick(len(D_STAMPS) + 1)
    if s < len(D_STAMPS):
        ev_["ts"] = D_STAMPS[s]
    if kind in ("search", "list"):
        ev_["returned"] = [D_IDS[d.pick(5)] for _ in range(d.pick(4))]
    elif kind == "show":
        ev_["id"] = D_IDS[d.pick(5)]
    elif kind == "use":
        ev_["outcome"] = "applied" if d.pick(4) else "ignored"
        a = d.pick(3)
        if a == 0:
            ev_["auto"] = True
        elif a == 1:
            ev_["attribution"] = "hook"
        if d.pick(3) == 0:
            ev_["triggered_from"] = "stop_hook"
        ev_["ids"] = [D_IDS[d.pick(5)] for _ in range(d.pick(4))]
        if d.pick(2):
            ev_["claim_excerpts"] = [
                ["", "x", None][d.pick(3)] for _ in range(d.pick(4))
            ]
    elif kind == "turn_audited":
        if d.pick(5) == 0:
            ev_["repeat"] = True
        if d.pick(3) == 0:
            ev_["verdict"] = "no_signal"
        if d.pick(2) == 0:
            ev_["triggered_from"] = "stop_hook"
        if d.pick(2):
            ev_["client_model"] = ["m1", "m2"][d.pick(2)]
    elif kind == "search_miss":
        if d.pick(4):
            ev_["session_id"] = "s1"
        h = d.pick(4)
        if h == 0:
            ev_["top_hit_ids"] = ["a"]
        elif h < 3:
            ev_["top_hits"] = [_hit(d) for _ in range(d.pick(4))]
        else:
            ev_["top_hits"] = "junk"
        ev_["event_id"] = D_ACKS[d.pick(4)]
        ev_["recent_retrieval_count"] = D_RECENTS[d.pick(len(D_RECENTS))]
        if d.pick(2):
            ev_["threshold_rule"] = ["v1_top1_high", "r2"][d.pick(2)]
    elif kind == "silent_miss_cutoff":
        ev_["cutoff_ts"] = D_STAMPS[d.pick(len(D_STAMPS))]
    elif kind == "miss_ack":
        ev_["event_id"] = D_ACKS[d.pick(4)]
    elif kind == "review_issued":
        ev_["review_id"] = ["r1", "r2"][d.pick(2)]
    elif kind == "write":
        ev_["review_id"] = ["r1", "r2"][d.pick(2)]
        ev_["status"] = "committed"
    elif kind == "session_brief":
        ev_["session"] = "c1"
        ev_["ids"] = [D_IDS[d.pick(5)] for _ in range(d.pick(3))]
    elif kind == "prompt_recall":
        ev_["session"] = "c1"
        ev_["shown_ids"] = [D_IDS[d.pick(5)] for _ in range(d.pick(3))]
        ev_["rule"] = ["rs-v9", "rs-v4"][d.pick(2)]
    return ev_


def draw_eval(d: _Draw) -> dict[str, Any]:
    """One eval case of the draws."""
    events = [draw_event(d) for _ in range(d.pick(20))]
    c: dict[str, Any] = {
        "events": events,
        "now": D_NOWS[d.pick(len(D_NOWS))],
        "since": D_BOUNDS[d.pick(len(D_BOUNDS))],
        "until": D_BOUNDS[d.pick(len(D_BOUNDS))],
        "scope": D_SCOPES[d.pick(len(D_SCOPES))],
        "min": D_MINS[d.pick(len(D_MINS))],
        "limit": D_LIMITS[d.pick(len(D_LIMITS))],
        "tomb": D_TOMBS[d.pick(len(D_TOMBS))],
        "ratio": D_RATIOS[d.pick(len(D_RATIOS))],
    }
    return c


D_SPANS: list[int | None] = [None, None, 0, 5 * DAY, 12 * DAY, -DAY]
D_RULES: list[list[list[str]] | None] = [
    None,
    None,
    [],
    [["v2", "v2_top1_high_score_50"], ["v1_top1_high", "v1_top1_high"]],
    [["w1", "w1_top1_v2_high"], ["w2", "w2_top1_v2_high_from_medium"]],
    [
        ["z", "v1_top1_high"],
        ["a", "v3_top1_high_dominant"],
        ["v1_top1_high", "v4_top1_high_strict_combined"],
    ],
]


def draw_sweep(d: _Draw) -> dict[str, Any]:
    """One sweep case of the draws."""
    events = [draw_event(d, miss=True) for _ in range(d.pick(20))]
    return {
        "events": events,
        "now": D_NOWS[d.pick(len(D_NOWS))],
        "since": D_SPANS[d.pick(len(D_SPANS))],
        "rules": D_RULES[d.pick(len(D_RULES))],
    }


def draws_digest(seed: int, count: int, sweep: bool) -> str:
    d = _Draw(seed)
    digest = hashlib.sha256()
    for _ in range(count):
        if sweep:
            got = sweep_report(draw_sweep(d))
        else:
            got = eval_report(draw_eval(d), MEMORIES)
        digest.update((json.dumps(got) + "\n").encode("ascii"))
    return digest.hexdigest()


# ---------------------------------------------------------------------------
# the files
# ---------------------------------------------------------------------------


LOGS: dict[str, list[Any]] = {"full": FULL, "mix": MIX}

# The case of each log's base: `compute_eval` of no log, and of the full
# log under the defaults `case` gives; the sweep of no log.
_BASE_CASES: dict[str, dict[str, Any]] = {
    "empty": {
        "k": "eval",
        "events": [],
        "now": NOW,
        "since": None,
        "until": None,
        "scope": None,
        "min": 30,
        "limit": 20,
        "tomb": None,
        "ratio": "0.0",
    },
    "full": {
        "k": "eval",
        "events": "full",
        "now": NOW,
        "since": None,
        "until": None,
        "scope": None,
        "min": 1,
        "limit": 20,
        "tomb": None,
        "ratio": "0.0",
    },
    "sweep": {"k": "sweep", "events": [], "now": NOW, "since": None, "rules": None},
}


def _report(c: dict[str, Any], table: list[Mem]) -> Any:
    return eval_report(c, table) if c["k"] == "eval" else sweep_report(c)


def _bases(table: list[Mem], names: list[str]) -> dict[str, Any]:
    return {name: _report(_BASE_CASES[name], table) for name in names}


def _rows(cases: list[dict[str, Any]], table: list[Mem]) -> list[dict[str, Any]]:
    bases = _bases(table, list(_BASE_CASES))
    rows: list[dict[str, Any]] = []
    for c in cases:
        events = c["events"]
        written = events if isinstance(events, str) else enc(events)
        got = _answer(_report(c, table), bases[c["base"]])
        bounds: dict[str, Any] = {k: enc(c[k]) for k in ("since", "until") if k in c}
        rows.append({**c, "events": written, **bounds, **got})
    return rows


def _header(
    fixture: str, count: int, table: list[Mem], logs: list[str], bases: list[str]
) -> dict[str, Any]:
    return {
        "fixture": fixture,
        "count": count,
        "memories": [list(m) for m in table],
        "logs": {name: enc(LOGS[name]) for name in logs},
        "bases": _bases(table, bases),
    }


def generate() -> dict[str, bytes]:
    _EVAL.clear()
    _SWEEP.clear()
    _eval_cases()
    _sweep_cases()
    rows = _rows([*_EVAL, *_SWEEP], MEMORIES)
    draws = {
        "k": "draws",
        "eval": [EVAL_SEED, EVAL_COUNT, draws_digest(EVAL_SEED, EVAL_COUNT, False)],
        "sweep": [SWEEP_SEED, SWEEP_COUNT, draws_digest(SWEEP_SEED, SWEEP_COUNT, True)],
    }
    header = _header("eval", len(rows), MEMORIES, list(LOGS), list(_BASE_CASES))
    return {"eval.jsonl": jsonl([header, *rows, draws])}


# ---------------------------------------------------------------------------
# past ASCII: eval_unicode.jsonl
# ---------------------------------------------------------------------------

UNICODE_MEMORIES: list[Mem] = [
    ("a", ["été"], "　Résumé is ready.　Next part.", "fact"),
    ("b", ["global"], " Stop! Then more", "fact"),
    ("c", ["global"], "Ends here.​Not a break. Done.", "fact"),
    ("é", ["été"], "᠎Leading U+180E.", "fact"),
]


def _unicode_cases() -> list[dict[str, Any]]:
    _EVAL.clear()
    ids = ["a", "b", "c", "é"]
    hooked = [dict(HOOK), search(2, ids), use(3, ids, auto=True)]
    case("summaries of bodies past ASCII", hooked)
    case("a scope past ASCII", hooked, scope="été")
    case(
        "excerpts of whitespace past ASCII are no excerpt",
        [
            search(2, ids),
            use(3, ["a"], claim_excerpts=["　"]),
            use(3, ["b"], claim_excerpts=["  "]),
            use(3, ["c"], claim_excerpts=["​"]),
            use(3, ["é"], claim_excerpts=["᠎"]),
            use(4, ["a", "a"], claim_excerpts=["　", "é"]),
        ],
    )
    case(
        "models and rules past ASCII",
        [
            audit(5, client_model="記"),
            miss(6, "e1", client_model="記", threshold_rule="é"),
        ],
    )
    return list(_EVAL)


def generate_unicode() -> dict[str, bytes]:
    """What reads the Unicode database: `str.strip` of excerpts and the
    summary line of bodies past ASCII."""
    rows = _rows(_unicode_cases(), UNICODE_MEMORIES)
    header = _header("eval_unicode", len(rows), UNICODE_MEMORIES, [], ["empty"])
    return {"eval_unicode.jsonl": jsonl([header, *rows])}


# ---------------------------------------------------------------------------
# the admin-recorded classification, the tool usage and the report:
# eval_usage.jsonl
# ---------------------------------------------------------------------------
#
# The first line is a header: ``count``, the rows that follow it before
# the draws; ``memories``, the record table of ``eval.jsonl``; ``logs``,
# the logs rows name (``full`` and ``usage``); ``version``, the version
# every report row passes.
#
# - ``k`` ``admin``: ``name``; ``ev``, the event. The answer is ``r``,
#   `is_admin_recorded_event(ev)`, or ``x``, the exception's class.
# - ``k`` ``usage``: ``name``; ``events``; ``now``; ``since``, a span in
#   microseconds or null. The answer is ``x``, or ``r``, the
#   `ToolUsageReport`'s `to_dict` whole, and ``sha256``, the SHA-256 of
#   its `json.dumps` text.
# - ``k`` ``report``: ``name``; ``events``; ``now``; ``since``; ``tomb``,
#   the tombstoned ids or null; ``ratio``, the ratio threshold's `repr`;
#   ``mems``, the positions of the records passed (all when absent). The
#   answer is ``x``, or ``r``, `report_summary` of the `ReportDocument`:
#   its scalar fields, ``window_is_alltime`` (``window_eval is
#   alltime_eval``) and the SHA-256 of `json.dumps` of each sub-report's
#   `to_dict`.
#
# The last line is the draws: ``usage``, ``[seed, count, sha256]``, the
# logs drawn from ``seed`` by `draw_usage` and the SHA-256 of each
# answer's line in turn (`usage_draw_answer`, `json.dumps`, a newline).
#
# Not gated: the kinds, tools, attributions and sessions are ASCII, and the
# stamps are forms every release from 3.11 reads alike.

USAGE_SEED = 20261203
USAGE_COUNT = 1000
VERSION = "9.0.0.dev0"

USAGE = [
    {"kind": "search", "ts": T(2)},
    {"kind": "search", "ts": T(3)},
    {"kind": "show", "ts": T(4)},
    {"kind": "use", "ts": T(5), "surface": "brief"},
    {"kind": "use", "ts": T(6), "session_id": "s1"},
    {"kind": "use", "ts": T(16), "surface": "recall"},
    {"kind": "episode_write", "ts": T(16)},
    {"kind": "episode_handoff", "ts": "bad"},
    {"kind": "restore", "ts": T(17), "attribution": "cli_tombstones_restore"},
    {"kind": "capture_grade", "ts": T(17)},
    {"kind": "search_miss", "ts": T(18)},
    {"kind": "mystery", "ts": T(18)},
    {"kind": "mystery"},
    {"kind": "Search", "ts": T(19)},
    {"kind": None, "ts": T(19)},
    {"kind": 3, "ts": T(19)},
    {"ts": T(19)},
    "junk",
    None,
    {"kind": "write", "ts": T(19, 12)},
]

USAGE_LOGS: dict[str, list[Any]] = {"full": FULL, "usage": USAGE}


def _usage_events(c: dict[str, Any]) -> list[Any]:
    events = c["events"]
    return USAGE_LOGS[events] if isinstance(events, str) else events


def _dumps_sha(d: dict[str, Any]) -> str:
    return _sha(json.dumps(d))


def admin_answer(event: Any) -> Any:
    """`is_admin_recorded_event` of an event: the answer, or the class."""
    try:
        return ev.is_admin_recorded_event(event)
    except Exception as exc:  # the class is the answer
        return type(exc).__name__


def usage_report(events: list[Any], now: str, since: int | None) -> Any:
    try:
        return ev.compute_tool_usage(
            events,
            since=None if since is None else timedelta(microseconds=since),
            now=_dt(now),
        ).to_dict()
    except Exception as exc:  # the class is the answer
        return {"x": type(exc).__name__}


def report_summary(doc: ev.ReportDocument) -> dict[str, Any]:
    return {
        "generated_at": doc.generated_at.isoformat(),
        "window_seconds": doc.window_seconds,
        "version": doc.version,
        "active_memory_count": doc.active_memory_count,
        "total_events": doc.total_events,
        "distinct_session_count": doc.distinct_session_count,
        "window_is_alltime": doc.window_eval is doc.alltime_eval,
        "window_eval": _dumps_sha(doc.window_eval.to_dict()),
        "alltime_eval": _dumps_sha(doc.alltime_eval.to_dict()),
        "sweep": _dumps_sha(doc.sweep.to_dict()),
        "tool_usage": _dumps_sha(doc.tool_usage.to_dict()),
    }


def report_answer(
    events: list[Any],
    now: str,
    since: int | None,
    tomb: list[str] | None,
    ratio: str,
    mems: list[int] | None,
) -> Any:
    picked = range(len(MEMORIES)) if mems is None else mems
    try:
        doc = ev.compute_report(
            [memory(MEMORIES[i]) for i in picked],
            events,
            now=_dt(now),
            since=None if since is None else timedelta(microseconds=since),
            tombstoned_ids=None if tomb is None else set(tomb),
            version=VERSION,
            cold_endorsement_ratio_threshold=float(ratio),
        )
    except Exception as exc:  # the class is the answer
        return {"x": type(exc).__name__}
    return report_summary(doc)


_USAGE_ROWS: list[dict[str, Any]] = []


def admin_case(name: str, event: Any) -> None:
    got = admin_answer(event)
    answer = {"x": got} if isinstance(got, str) else {"r": got}
    _USAGE_ROWS.append({"k": "admin", "name": name, "ev": event, **answer})


def usage_case(
    name: str, events: list[Any] | str, *, now: str = NOW, since: int | None = None
) -> None:
    got = usage_report(_usage_events({"events": events}), now, since)
    answer = got if "x" in got else {"r": got, "sha256": _dumps_sha(got)}
    _USAGE_ROWS.append(
        {
            "k": "usage",
            "name": name,
            "events": events,
            "now": now,
            "since": since,
            **answer,
        }
    )


def report_case(
    name: str,
    events: list[Any] | str,
    *,
    now: str = NOW,
    since: int | None = None,
    tomb: list[str] | None = None,
    ratio: str = "0.0",
    mems: list[int] | None = None,
) -> None:
    got = report_answer(
        _usage_events({"events": events}), now, since, tomb, ratio, mems
    )
    row: dict[str, Any] = {
        "k": "report",
        "name": name,
        "events": events,
        "now": now,
        "since": since,
        "tomb": tomb,
        "ratio": ratio,
    }
    if mems is not None:
        row["mems"] = mems
    answer = got if "x" in got else {"r": got}
    _USAGE_ROWS.append({**row, **answer})


def _admin_cases() -> None:
    from bettermemory.eval_model import (
        _KNOWN_SIDE_EFFECT_KINDS,
        _TOOL_EVENT_KIND_TO_TOOL,
    )

    for kind in sorted(_KNOWN_SIDE_EFFECT_KINDS):
        admin_case(f"the side-effect kind {kind}", {"kind": kind})
    for kind in _TOOL_EVENT_KIND_TO_TOOL:
        admin_case(f"the tool kind {kind}", {"kind": kind})
    for kind in ["other", "", "Capture_grade", "capture_grade "]:
        admin_case(f"the kind {kind!r}", {"kind": kind})
    admin_case("no kind", {})
    for other in [None, 0, 1, 1.5, True, False]:
        admin_case(f"a kind of {other!r} is absent from the set", {"kind": other})
    admin_case("a list kind is unhashable", {"kind": []})
    admin_case("a dict kind is unhashable", {"kind": {}})
    admin_case("a list of an admin kind is unhashable", {"kind": ["capture_grade"]})
    admin_case(
        "the kind is read before the attribution",
        {"kind": [], "attribution": "cli_restore"},
    )
    admin_case(
        "an admin kind under a model attribution",
        {"kind": "capture_grade", "attribution": "model"},
    )
    for attribution in [
        "cli_tombstones_restore",
        "cli_",
        "CLI_restore",
        "cli",
        "xcli_",
        " cli_x",
        "model",
        "hook",
        "",
    ]:
        admin_case(
            f"attribution {attribution!r} on restore",
            {"kind": "restore", "attribution": attribution},
        )
    for value in [5, None, True, ["cli_"], {"cli_": 1}]:
        admin_case(
            f"a non-str attribution {value!r} is in-session",
            {"kind": "use", "attribution": value},
        )
    admin_case("an unhashable attribution on no kind", {"attribution": ["cli_"]})
    events: list[Any] = [
        [1],
        "cli_",
        "capture_grade",
        None,
        7,
        [{"kind": "capture_grade"}],
    ]
    for event in events:
        admin_case(f"the event {event!r} has no get", event)


def _usage_cases() -> None:
    usage_case("an empty log", [])
    usage_case("an empty log since 0", [], since=0)
    usage_case("the usage log all-time", "usage")
    usage_case("the usage log over five days", "usage", since=5 * DAY)
    usage_case("since 0: a stamp at now counts", "usage", since=0, now=T(19))
    usage_case("a negative since: the cutoff after now", "usage", since=-DAY, now=T(18))
    usage_case("since truncated toward zero", [], since=1_500_000)
    usage_case("a negative since truncated toward zero", [], since=-1_500_000)
    usage_case(
        "since past 2**34 seconds rounds up as total_seconds",
        [],
        since=17_200_000_000_999_999,
    )
    usage_case("since past 64 bits", [], since=10**19)
    usage_case("since back past year 1", [], since=800_000 * DAY)
    usage_case("a negative since past year 9999", [], since=-3_000_000 * DAY)
    usage_case("a naive now all-time", "usage", now=NAIVE_NOW)
    usage_case(
        "a naive now under a window meets an aware stamp",
        "usage",
        now=NAIVE_NOW,
        since=DAY,
    )
    usage_case(
        "a naive now under a window and no readable stamp",
        [
            {"kind": "search", "ts": "bad"},
            {"kind": "search"},
            {"kind": "show", "ts": 5},
        ],
        now=NAIVE_NOW,
        since=DAY,
    )
    usage_case(
        "values that are not dicts only", [None, "search", 3, [{"kind": "search"}]]
    )
    usage_case(
        "unreadable stamps count all-time",
        [{"kind": "search", "ts": "bad"}, {"kind": "show"}, {"kind": "write", "ts": 3}],
    )
    usage_case(
        "unreadable stamps leave the window",
        [
            {"kind": "search", "ts": "bad"},
            {"kind": "show"},
            {"kind": "write", "ts": T(19)},
        ],
        since=DAY,
    )
    usage_case(
        "settlements are no tool call",
        [
            {"kind": "use", "surface": "brief"},
            {"kind": "use", "surface": "recall"},
            {"kind": "use", "surface": "other"},
            {"kind": "use", "surface": None},
            {"kind": "show", "surface": "brief"},
        ],
    )
    usage_case(
        "only a use row a call wrote is a call",
        [
            {"kind": "use", "attribution": "model"},
            {"kind": "use", "attribution": "hook", "auto": False},
            {"kind": "use", "attribution": "auto", "auto": True},
            {"kind": "use", "auto": True},
            {"kind": "use", "auto": False},
            {"kind": "use", "auto": "yes"},
            {"kind": "use", "attribution": None, "auto": 0},
            {"kind": "use", "attribution": 3},
        ],
    )
    usage_case(
        "a retired tool has a row where the log holds its call",
        [{"kind": "episode_write"}, {"kind": "miss_ack"}, {"kind": "verify"}],
    )
    usage_case("an unhashable surface on a use row", [{"kind": "use", "surface": []}])
    usage_case(
        "an unhashable surface on a show row",
        [{"kind": "show", "surface": []}, {"kind": "use", "surface": ["brief"]}],
    )
    usage_case(
        "side-effect kinds are skipped, the rest unmapped in first-seen order",
        [
            {"kind": "zeta"},
            {"kind": "capture_grade"},
            {"kind": "alpha"},
            {"kind": "turn_audited"},
            {"kind": "zeta"},
            {"kind": "Search"},
            {"kind": ""},
            {"kind": "silent_miss_cutoff"},
        ],
    )
    usage_case(
        "ties sorted by tool name",
        [{"kind": "write"}, {"kind": "show"}, {"kind": "search"}],
    )
    usage_case(
        "shares of seven calls",
        [
            {"kind": k}
            for k in [
                "use",
                "use",
                "use",
                "restore",
                "miss_ack",
                "episode_handoff",
                "verify",
            ]
        ],
    )
    usage_case(
        "non-str kinds count in the window only",
        [{"kind": None}, {"kind": 1}, {"kind": True}, {"kind": []}, {"kind": {}}, {}],
    )
    usage_case(
        "the window against the scanned count",
        [
            {"kind": "search", "ts": T(1)},
            {"kind": "search", "ts": T(19)},
            {"kind": 7, "ts": T(19)},
            {"kind": "use", "surface": "brief", "ts": T(19)},
            {"kind": "zeta", "ts": T(2)},
            {"kind": "zeta", "ts": "2026-10-19T02:00:00+02:00"},
        ],
        since=2 * DAY,
    )


SESSIONS = [
    {"kind": "search", "session_id": "s1"},
    {"kind": "show", "session_id": "s1"},
    {"kind": "search", "session_id": "s2"},
    {"kind": "session_brief", "session": "c1"},
    {"kind": "capture_grade", "session_id": "s9"},
    {"kind": "restore", "session_id": "s8", "attribution": "cli_tombstones_restore"},
    {"kind": "restore", "session_id": "s7", "attribution": "model"},
    {"kind": "use", "session_id": "", "session": "c2"},
    {"kind": "use", "session_id": 0, "session": "c3"},
    {"kind": "use", "session_id": 5, "session": "c4"},
    {"kind": "use", "session_id": [], "session": "c5"},
    {"kind": "use", "session_id": ["x"], "session": "c6"},
    {"kind": "use", "session_id": None, "session": ""},
    {"kind": "use", "session": 3},
    "s10",
]


def _report_cases() -> None:
    report_case("an empty log and no records", [], mems=[])
    report_case("an empty log since 0", [], since=0)
    report_case("the full log all-time", "full")
    report_case("the full log over ten days", "full", since=10 * DAY)
    report_case(
        "tombstones and a ratio reach both columns",
        "full",
        since=10 * DAY,
        tomb=["a"],
        ratio="0.5",
    )
    report_case("the usage log", "usage", since=3 * DAY)
    report_case("sessions under admin rows and falsy ids", SESSIONS)
    report_case("a list kind", [{"kind": []}])
    report_case("an unhashable surface on a use row", [{"kind": "use", "surface": []}])
    report_case("since past the calendar", [], since=800_000 * DAY)
    report_case("a naive now all-time", "usage", now=NAIVE_NOW)
    report_case("a naive now under a window", "usage", now=NAIVE_NOW, since=DAY)
    report_case("since truncated", [], since=-1_500_000)
    report_case(
        "since past 2**34 seconds rounds up as total_seconds",
        [],
        since=17_200_000_000_999_999,
    )


U_KINDS: list[Any] = [
    "search",
    "show",
    "use",
    "use",
    "write",
    "episode_write",
    "restore",
    "rename_scope",
    "miss_ack",
    "capture_grade",
    "recall_grade",
    "silent_miss_cutoff",
    "search_miss",
    "session_brief",
    "turn_audited",
    "other",
    "zeta",
    "Search",
    None,
    3,
    True,
]
U_STAMPS = [
    "2026-10-02T00:00:00Z",
    "2026-10-12T00:00:00+02:00",
    "2026-10-16T00:00:00",
    "2026-10-19T23:00:00Z",
    "2026-10-20T00:00:00Z",
    "bad",
]
U_ATTRS: list[Any] = ["model", "hook", "cli_restore", "CLI_restore", "cli", 5]
U_SIDS: list[Any] = ["s1", "s2", "", None, 0]
U_SESSIONS = ["c1", "s1", ""]
U_SURFACES = ["brief", "recall", "other"]
U_NOWS = [NOW, NOW, "2026-10-14T00:00:00+02:00", NAIVE_NOW]
U_SPANS: list[int | None] = [None, None, 0, 5 * DAY, 12 * DAY, -DAY]
U_TOMBS: list[list[str] | None] = [None, ["a"]]


def _maybe(d: _Draw, options: list[Any]) -> tuple[bool, Any]:
    i = d.pick(len(options) + 1)
    return (i < len(options), options[i] if i < len(options) else None)


def draw_usage_event(d: _Draw) -> Any:
    """One event of the usage draws; the native test draws it by the same
    steps. Each field is one of its options or absent."""
    if d.pick(25) == 0:
        return [None, "s", 3, [1]][d.pick(4)]
    out: dict[str, Any] = {}
    for key, options in (
        ("kind", U_KINDS),
        ("ts", U_STAMPS),
        ("attribution", U_ATTRS),
        ("session_id", U_SIDS),
        ("session", U_SESSIONS),
    ):
        has, value = _maybe(d, options)
        if has:
            out[key] = value
    if out.get("kind") == "use":
        has, value = _maybe(d, U_SURFACES)
        if has:
            out["surface"] = value
    return out


def draw_usage(d: _Draw) -> dict[str, Any]:
    events = [draw_usage_event(d) for _ in range(d.pick(16))]
    return {
        "events": events,
        "now": U_NOWS[d.pick(len(U_NOWS))],
        "since": U_SPANS[d.pick(len(U_SPANS))],
        "tomb": U_TOMBS[d.pick(len(U_TOMBS))],
    }


def usage_draw_answer(c: dict[str, Any]) -> dict[str, Any]:
    """A drawn log's answer: `is_admin_recorded_event` of each dict (null
    for any other value), the tool usage under the drawn window, and the
    report's summary."""
    events = c["events"]
    return {
        "admin": [admin_answer(e) if isinstance(e, dict) else None for e in events],
        "usage": usage_report(events, c["now"], c["since"]),
        "report": report_answer(events, c["now"], c["since"], c["tomb"], "0.0", None),
    }


def usage_draws_digest(seed: int, count: int) -> str:
    d = _Draw(seed)
    digest = hashlib.sha256()
    for _ in range(count):
        line = json.dumps(usage_draw_answer(draw_usage(d)))
        digest.update((line + "\n").encode("ascii"))
    return digest.hexdigest()


def generate_usage() -> dict[str, bytes]:
    """`is_admin_recorded_event`, `compute_tool_usage` and
    `compute_report` (unit eval-3)."""
    _USAGE_ROWS.clear()
    _admin_cases()
    _usage_cases()
    _report_cases()
    rows = [enc(r) for r in _USAGE_ROWS]
    header = {
        "fixture": "eval_usage",
        "count": len(rows),
        "memories": [list(m) for m in MEMORIES],
        "logs": {name: enc(log) for name, log in USAGE_LOGS.items()},
        "version": VERSION,
    }
    draws = {
        "k": "draws",
        "usage": [USAGE_SEED, USAGE_COUNT, usage_draws_digest(USAGE_SEED, USAGE_COUNT)],
    }
    return {"eval_usage.jsonl": jsonl([header, *rows, draws])}
