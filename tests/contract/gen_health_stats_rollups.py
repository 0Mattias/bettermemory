"""Fixtures: the rollups of `health_stats.py`, units health_stats-1b and
health_stats-3 (``health_stats_rollups.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/health_stats/rollups.rs``. This pins
it to `_build_actor_slices`, `_count_post_cutoff`, `_silent_miss_stats`,
`_build_recent_silent_misses` and `provenance_debt`, each called here as
`health.compute_health` calls it.

The first line is a header with the count of rows. Then one row per case,
by kind ``k``, each with a ``name`` and either ``out``, the answer, or
``x``, the class of the exception raised:

- ``actors``: the seven counters of `_build_actor_slices` (``memories``,
  ``in_window``, ``events``, ``searches``, ``applies`` as ``[client,
  count]`` pairs; ``models`` and ``principals`` as ``[client, [[name,
  count], ...]]``), in insertion order, an undeclared client null; ``out``
  is `ActorSlices.to_dict()`.
- ``post``: ``stamps`` and ``cutoff`` of `_count_post_cutoff`; ``out`` the
  count.
- ``silent``: ``audited`` (``[ts, verdict]``), ``misses`` (``[ts,
  top_hit_id, event_id, query_preview]``), ``cutoff``, ``tombstoned`` and
  ``acked`` (null for the default) of `_silent_miss_stats`; ``out`` is
  `SilentMissStats.to_dict()`.
- ``recent``: ``misses``, ``cutoff``, ``tombstoned``, ``acked`` and
  ``cap`` (null for the default) of `_build_recent_silent_misses`; ``out``
  is each `RecentSilentMiss.to_dict()`.
- ``provenance``: a store's ``has_key``, ``counts`` (``[label, count]``)
  and ``ids``, and ``memories`` (``[id, scopes, body, created]``) of
  `provenance_debt`; ``out`` is `ProvenanceDebt.to_dict()` or null.

Every datetime is a `fromisoformat` text (an offset kept, a naive one
naive) or null. Every dict of an answer is written as its ``[key, value]``
pairs in order, so the order a consumer reads is pinned.

The last line is a sweep: ``count`` cases drawn by `draw_case` from
``seed``, each answered by all four rollups of 1b over one drawn input
(without its inputs), and the SHA-256 of each answer's compact JSON line
(sorted keys, ASCII) in turn.

The file is not gated: its texts are ASCII but for one client in the BMP
(ordered by code point, which no Unicode release changes), the bodies
`first_summary_line` reads are ASCII, and every stamp is a form every
release from 3.11 reads alike (``+00:00`` and ``+HH:MM`` offsets, naive).
"""

from __future__ import annotations

import hashlib
from collections import Counter, defaultdict
from datetime import datetime
from typing import Any

from bettermemory import health_stats as hs
from bettermemory.models import Confidence, Memory, Source

from ._common import dumps_line, jsonl

_MASK = (1 << 64) - 1
SWEEP_SEED = 20261210
SWEEP_COUNT = 2000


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
# answers
# ---------------------------------------------------------------------------


def _dt(text: str | None) -> datetime | None:
    return None if text is None else _at(text)


def _at(text: str) -> datetime:
    return datetime.fromisoformat(text)


def ordered(value: Any) -> Any:
    """A `to_dict` answer with every dict as its ``[key, value]`` pairs."""
    if isinstance(value, dict):
        return [[k, ordered(v)] for k, v in value.items()]
    if isinstance(value, list):
        return [ordered(v) for v in value]
    return value


def _counter(pairs: list[Any]) -> Counter[str | None]:
    out: Counter[str | None] = Counter()
    for key, n in pairs:
        out[key] = n
    return out


def _census(rows: list[Any]) -> defaultdict[str | None, Counter[str]]:
    out: defaultdict[str | None, Counter[str]] = defaultdict(Counter)
    for key, inner in rows:
        bucket = out[key]
        for name, n in inner:
            bucket[name] = n
    return out


def answer_actors(c: dict[str, Any]) -> dict[str, Any]:
    slices = hs._build_actor_slices(
        memories=_counter(c["memories"]),
        memories_in_window=_counter(c["in_window"]),
        models=_census(c["models"]),
        principals=_census(c["principals"]),
        events=_counter(c["events"]),
        searches=_counter(c["searches"]),
        applies=_counter(c["applies"]),
    )
    return {"out": ordered(slices.to_dict())}


def _raising(f: Any) -> dict[str, Any]:
    try:
        return {"out": f()}
    except Exception as exc:  # the class is the answer
        return {"x": type(exc).__name__}


def answer_post(c: dict[str, Any]) -> dict[str, Any]:
    return _raising(
        lambda: hs._count_post_cutoff([_dt(t) for t in c["stamps"]], _dt(c["cutoff"]))
    )


def _misses(rows: list[Any]) -> list[Any]:
    return [(_dt(ts), top, eid, q) for ts, top, eid, q in rows]


def answer_silent(c: dict[str, Any]) -> dict[str, Any]:
    acked = None if c["acked"] is None else set(c["acked"])
    return _raising(
        lambda: ordered(
            hs._silent_miss_stats(
                audited=[(_dt(ts), v) for ts, v in c["audited"]],
                miss_events=_misses(c["misses"]),
                cutoff=_dt(c["cutoff"]),
                tombstoned_ids=set(c["tombstoned"]),
                acknowledged_event_ids=acked,
            ).to_dict()
        )
    )


def answer_recent(c: dict[str, Any]) -> dict[str, Any]:
    extra = {} if c["cap"] is None else {"cap": c["cap"]}
    return _raising(
        lambda: [
            ordered(row.to_dict())
            for row in hs._build_recent_silent_misses(
                _misses(c["misses"]),
                cutoff=_dt(c["cutoff"]),
                tombstoned_ids=set(c["tombstoned"]),
                acknowledged_event_ids=set(c["acked"]),
                **extra,
            )
        ]
    )


class _Store:
    """The three reads `provenance_debt` makes of a store."""

    def __init__(self, has_key: bool, counts: list[Any], ids: list[str]) -> None:
        self._has_key = has_key
        self._counts = counts
        self._ids = ids

    @property
    def has_key(self) -> bool:
        return self._has_key

    def provenance_counts(self) -> dict[str, int]:
        return {label: n for label, n in self._counts}

    def unaccounted_ids(self) -> list[str]:
        return list(self._ids)


def _memory(mid: str, scopes: list[str], body: str, created: datetime) -> Memory:
    return Memory.model_construct(
        id=mid,
        created=created,
        updated=created,
        scopes=list(scopes),
        confidence=Confidence.HIGH,
        source=Source.INFERRED,
        body=body,
    )


def answer_provenance(c: dict[str, Any]) -> dict[str, Any]:
    memories = [
        _memory(mid, scopes, body, _at(created))
        for mid, scopes, body, created in c["memories"]
    ]
    debt = hs.provenance_debt(_Store(c["has_key"], c["counts"], c["ids"]), memories)
    return {"out": None if debt is None else ordered(debt.to_dict())}


ANSWERS = {
    "actors": answer_actors,
    "post": answer_post,
    "silent": answer_silent,
    "recent": answer_recent,
    "provenance": answer_provenance,
}


# ---------------------------------------------------------------------------
# the hand-built cases
# ---------------------------------------------------------------------------

_CASES: list[dict[str, Any]] = []


def case(k: str, name: str, **inputs: Any) -> None:
    _CASES.append({"k": k, "name": name, **inputs})


def T(day: int, hour: int = 0, off: str = "+00:00", frac: str = "") -> str:
    return f"2026-10-{day:02d}T{hour:02d}:00:00{frac}{off}"


def actors(name: str, **counters: Any) -> None:
    inputs: dict[str, Any] = {
        "memories": [],
        "in_window": [],
        "models": [],
        "principals": [],
        "events": [],
        "searches": [],
        "applies": [],
    }
    inputs.update(counters)
    case("actors", name, **inputs)


def silent(
    name: str,
    audited: list[Any] | None = None,
    misses: list[Any] | None = None,
    cutoff: str | None = None,
    tombstoned: tuple[str, ...] = (),
    acked: list[str] | None = None,
) -> None:
    case(
        "silent",
        name,
        audited=audited or [],
        misses=misses or [],
        cutoff=cutoff,
        tombstoned=sorted(tombstoned),
        acked=acked,
    )


def recent(
    name: str,
    misses: list[Any],
    cutoff: str | None = None,
    tombstoned: tuple[str, ...] = (),
    acked: tuple[str, ...] = (),
    cap: int | None = None,
) -> None:
    case(
        "recent",
        name,
        misses=misses,
        cutoff=cutoff,
        tombstoned=sorted(tombstoned),
        acked=sorted(acked),
        cap=cap,
    )


def provenance(
    name: str,
    has_key: bool = True,
    counts: list[Any] | None = None,
    ids: list[str] | None = None,
    memories: list[Any] | None = None,
) -> None:
    case(
        "provenance",
        name,
        has_key=has_key,
        counts=counts or [],
        ids=ids or [],
        memories=memories or [],
    )


def M(mid: str, body: str = "A body.", created: str | None = None) -> list[Any]:
    return [mid, ["global", "p:x"], body, created or T(1)]


def _cases() -> None:
    actors("actors: every counter empty still answers the undeclared bucket")
    actors(
        "actors: the union of every counter's keys, memory-side and event-side",
        memories=[["w", 2]],
        in_window=[["iw", 1]],
        events=[["e", 4], [None, 3]],
        searches=[["s", 2]],
        applies=[["ap", 1]],
        models=[["mo", [["m1", 1]]]],
        principals=[["pr", [["p1", 1]]]],
    )
    actors(
        "actors: memories descending, then client by code point",
        memories=[["b", 2], ["a", 2], ["Z", 2], ["é", 2], ["c", 5], [None, 9]],
        events=[["x", 7], ["c", 1]],
    )
    actors(
        "actors: an empty client is declared, first of its memory count",
        memories=[["", 1], ["a", 1], [None, 1]],
    )
    actors(
        "actors: zero and negative counts as stored, sorted by value",
        memories=[["a", 0], ["b", -2], ["c", 1]],
        in_window=[["a", -1]],
        applies=[["d", 0]],
    )
    actors(
        "actors: models and principals keep their insertion order",
        memories=[["a", 3], [None, 2]],
        models=[["a", [["zeta", 1], ["alpha", 4], ["mid", 2]]], [None, [["m", 1]]]],
        principals=[[None, [["p2", 1], ["p1", 3]]], ["a", [["q", 1]]]],
    )
    actors(
        "actors: a client present with an empty counter in models still slices",
        models=[["ghost", []]],
        principals=[["spirit", []], [None, []]],
    )
    actors(
        "actors: insertion order of the counters is no part of the answer",
        memories=[["c", 1], ["b", 1], ["a", 1]],
        events=[["a", 2], ["c", 3]],
        searches=[["b", 1]],
    )

    case(
        "post",
        "post: no cutoff counts every stamp, None included",
        stamps=[T(1), None, "2026-10-01T00:00:00", None],
        cutoff=None,
    )
    case(
        "post",
        "post: at or after the cutoff, by instant",
        stamps=[T(5), T(5, 2, "+02:00"), T(5, 1, "+02:00"), T(4), T(6), None],
        cutoff=T(5),
    )
    case(
        "post",
        "post: a naive stamp against an aware cutoff is TypeError",
        stamps=[T(5), "2026-10-06T00:00:00"],
        cutoff=T(5),
    )
    case(
        "post",
        "post: naive stamps against a naive cutoff by the wall clock",
        stamps=["2026-10-05T00:00:00", "2026-10-04T23:00:00"],
        cutoff="2026-10-05T00:00:00",
    )
    case("post", "post: an empty list asks no comparison", stamps=[], cutoff=T(5))
    case(
        "post",
        "post: only None stamps ask no comparison",
        stamps=[None, None],
        cutoff="2026-10-05T00:00:00",
    )

    silent("silent: nothing at all")
    silent(
        "silent: the verdict split, None miss-capable, only no_signal apart",
        audited=[
            [T(1), "no_signal"],
            [T(1), None],
            [T(1), "miss"],
            [T(1), ""],
            [T(1), "NO_SIGNAL"],
            [None, "no_signal"],
            [None, None],
        ],
    )
    silent(
        "silent: the cutoff on both buckets and the misses, equal instants kept",
        audited=[
            [T(4), "miss"],
            [T(5, 2, "+02:00"), "miss"],
            [None, "miss"],
            [T(4), "no_signal"],
            [T(6), "no_signal"],
            [None, "no_signal"],
        ],
        misses=[
            [T(4), "a", "e1", "q"],
            [T(5), "a", "e2", "q"],
            [None, "b", "e3", "q"],
            [T(6, 3, "+02:00"), "c", "e4", None],
        ],
        cutoff=T(5),
    )
    silent(
        "silent: tombstoned top hits and acked ids drop, None ids fall through",
        misses=[
            [T(5), "t", "e1", "q"],
            [T(5), None, "e2", "q"],
            [T(5), "a", "e3", "q"],
            [T(5), "a", None, "q"],
            [T(5), "b", "e4", None],
            [T(5), None, None, None],
        ],
        tombstoned=("t", "x"),
        acked=["e3", "zz"],
    )
    silent(
        "silent: the default ack set is empty",
        misses=[[T(5), "a", "e3", "q"], [T(5), "a", "e3", "q"]],
        acked=None,
    )
    silent(
        "silent: unique memories count distinct top hits, repeats and None",
        misses=[
            [T(5), "a", "e1", "q"],
            [T(5), "a", "e1", "q"],
            [T(6), "b", None, "q"],
            [T(6), None, None, "q"],
        ],
        acked=[],
    )
    silent(
        "silent: a naive miss stamp against an aware cutoff is TypeError, "
        "tombstoned or not",
        misses=[["2026-10-06T00:00:00", "t", "e1", "q"]],
        cutoff=T(5),
        tombstoned=("t",),
    )
    silent(
        "silent: a naive audit stamp against an aware cutoff is TypeError",
        audited=[["2026-10-06T00:00:00", "no_signal"]],
        cutoff=T(5),
    )
    silent(
        "silent: naive stamps with no cutoff ask no comparison",
        audited=[["2026-10-06T00:00:00", "miss"]],
        misses=[["2026-10-06T00:00:00", "a", "e1", "q"]],
    )

    misses12 = [[T(d), f"m{d}", f"e{d}", f"q{d}"] for d in range(1, 13)]
    recent("recent: newest first, capped at ten by default", misses12)
    recent("recent: a cap of zero", misses12, cap=0)
    recent("recent: a negative cap slices from the end", misses12, cap=-3)
    recent("recent: a cap past the length", misses12[:3], cap=50)
    recent("recent: a cap past the length backwards", misses12[:3], cap=-50)
    recent(
        "recent: no stamp sorts last, the rows in their given order",
        [
            [None, "a", "e1", "q1"],
            [T(2), "b", "e2", "q2"],
            [None, "c", "e3", "q3"],
            [T(1), "d", "e4", "q4"],
        ],
    )
    recent(
        "recent: one second, whole and fractional, by datetime not text",
        [
            [T(5), "a", "e1", "q"],
            [T(5, frac=".500000"), "b", "e2", "q"],
            [T(5, frac=".000001"), "c", "e3", "q"],
        ],
        cap=2,
    )
    recent(
        "recent: equal instants at other offsets keep the order given",
        [
            [T(5, 2, "+02:00"), "a", "e1", "q"],
            [T(5), "b", "e2", "q"],
            [T(4, 22, "-02:00"), "c", "e3", "q"],
            [T(6), "d", "e4", "q"],
        ],
    )
    recent(
        "recent: a stamp before the aware floor sorts after the unstamped",
        [
            ["0001-01-01T00:30:00+01:00", "a", "e1", "q"],
            [None, "b", "e2", "q"],
            ["0001-01-01T00:00:00+00:00", "c", "e3", "q"],
            [T(1), "d", "e4", "q"],
        ],
    )
    recent(
        "recent: a stamp in year one after the floor sorts before the unstamped",
        [
            [None, "a", "e1", "q"],
            ["0001-06-01T00:00:00+00:00", "b", "e2", "q"],
            [None, "c", "e3", "q"],
            ["0001-01-01T00:00:00.000001+00:00", "d", "e4", "q"],
        ],
    )
    recent(
        "recent: a stamp that ties the floor keeps the order given",
        [
            ["0001-01-01T00:00:00+00:00", "b", "e2", "q"],
            [None, "a", "e1", "q"],
            ["0001-01-01T01:00:00+01:00", "c", "e3", "q"],
        ],
    )
    recent(
        "recent: the three filters, as the stats apply them",
        [
            [T(4), "a", "e1", "q"],
            [None, "a", "e0", "q"],
            [T(6), "t", "e2", "q"],
            [T(6), "a", "e3", "q"],
            [T(6), None, None, None],
            [T(7), "b", None, "q"],
        ],
        cutoff=T(5),
        tombstoned=("t",),
        acked=("e3",),
    )
    recent(
        "recent: a naive and an aware survivor is TypeError",
        [["2026-10-06T00:00:00", "a", "e1", "q"], [T(5), "b", "e2", "q"]],
    )
    recent(
        "recent: a naive survivor and an unstamped one is TypeError",
        [["2026-10-06T00:00:00", "a", "e1", "q"], [None, "b", "e2", "q"]],
    )
    recent(
        "recent: one naive survivor asks no comparison",
        [["2026-10-06T00:00:00", "a", "e1", "q"]],
    )
    recent(
        "recent: naive survivors by the wall clock",
        [
            ["2026-10-06T00:00:00", "a", "e1", "q"],
            ["2026-10-07T00:00:00", "b", "e2", "q"],
            ["2026-10-06T00:00:00", "c", "e3", "q"],
        ],
    )
    recent(
        "recent: a mix the filters remove first asks no sort comparison",
        [["2026-10-06T00:00:00", "t", "e1", "q"], [T(5), "b", "e2", "q"]],
        tombstoned=("t",),
    )
    recent(
        "recent: the stamp keeps its own offset, UTC as Z",
        [[T(5, 2, "+02:00"), "a", "e1", "q"], [T(4, frac=".250000"), "b", "e2", "q"]],
    )

    provenance(
        "provenance: no key answers null",
        has_key=False,
        counts=[["signed", 1]],
        ids=["a"],
        memories=[M("a")],
    )
    provenance("provenance: an empty store", counts=[], ids=[])
    provenance(
        "provenance: counts as read, rows in the ids' order, unknown ids skipped",
        counts=[["unaccounted", 3], ["signed", 2], ["imported", 1]],
        ids=["c", "zz", "a", "b"],
        memories=[M("a", "First. Second."), M("b"), M("c", "c\nline two")],
    )
    provenance(
        "provenance: a repeated id gives a repeated row and counts twice",
        counts=[["unaccounted", 2]],
        ids=["a", "a"],
        memories=[M("a")],
    )
    provenance(
        "provenance: of two memories with one id the last is read",
        counts=[["unaccounted", 1]],
        ids=["a"],
        memories=[M("a", "the first one."), M("a", "the last one.", T(2, 3, "+02:00"))],
    )
    provenance(
        "provenance: rows capped at twenty, the total uncapped",
        counts=[["unaccounted", 25]],
        ids=["zz"] + [f"m{i:02d}" for i in range(25)],
        memories=[M(f"m{i:02d}") for i in range(25)],
    )
    provenance(
        "provenance: the summary is the first sentence or eighty characters",
        counts=[["unaccounted", 3]],
        ids=["long", "dotted", "blank"],
        memories=[
            M("long", "word " * 30),
            M("dotted", "  Set user.name to 1.0.2 now! Then more."),
            M("blank", "   \n  "),
        ],
    )
    provenance(
        "provenance: created keeps its offset, a naive one none",
        counts=[["unaccounted", 2]],
        ids=["a", "b"],
        memories=[
            M("a", created=T(3, 5, "+05:30")),
            M("b", created="2026-10-03T00:00:00"),
        ],
    )


# ---------------------------------------------------------------------------
# the sweep
# ---------------------------------------------------------------------------

S_STAMPS = [
    "2026-10-01T00:00:00+00:00",
    "2026-10-04T12:00:00+00:00",
    "2026-10-04T14:00:00+02:00",
    "2026-10-08T00:00:00.500000+00:00",
    "2026-10-08T00:00:00+00:00",
]
S_NAIVE = "2026-10-05T00:00:00"
S_IDS = ["a", "b", "c", "t"]
S_EIDS = ["e0", "e1", "e2"]
S_VERDICTS = [None, "no_signal", "miss"]
S_PREVIEWS = [None, "q", "p <|endoftext|>"]
S_CLIENTS = [None, "c1", "c2", "C3", ""]
S_MODELS = ["m1", "m2", "m3"]


def _stamp(d: _Draw) -> str | None:
    if d.pick(30) == 0:
        return S_NAIVE
    s = d.pick(len(S_STAMPS) + 1)
    return None if s == len(S_STAMPS) else S_STAMPS[s]


def _opt(d: _Draw, items: list[Any]) -> Any:
    i = d.pick(len(items) + 1)
    return None if i == len(items) else items[i]


def _pairs(d: _Draw) -> list[Any]:
    out: dict[str | None, int] = {}
    for _ in range(d.pick(4)):
        key = S_CLIENTS[d.pick(len(S_CLIENTS))]
        out[key] = d.pick(5)
    return [[k, v] for k, v in out.items()]


def _nested(d: _Draw) -> list[Any]:
    out: dict[str | None, dict[str, int]] = {}
    for _ in range(d.pick(3)):
        key = S_CLIENTS[d.pick(len(S_CLIENTS))]
        inner = out.setdefault(key, {})
        for _ in range(d.pick(3)):
            name = S_MODELS[d.pick(len(S_MODELS))]
            inner[name] = d.pick(4) + 1
    return [[k, list(map(list, v.items()))] for k, v in out.items()]


def draw_case(d: _Draw) -> dict[str, Any]:
    """One input of the sweep; the native test draws it by the same steps,
    in this order."""
    audited = [[_stamp(d), S_VERDICTS[d.pick(3)]] for _ in range(d.pick(6))]
    misses = [
        [_stamp(d), _opt(d, S_IDS), _opt(d, S_EIDS), S_PREVIEWS[d.pick(3)]]
        for _ in range(d.pick(8))
    ]
    cutoff = _stamp(d) if d.pick(2) == 0 else None
    tombstoned = [i for i in S_IDS if d.pick(3) == 0]
    acked = None if d.pick(3) == 0 else [e for e in S_EIDS if d.pick(2) == 0]
    cap = d.pick(14) - 3
    census = {
        "memories": _pairs(d),
        "in_window": _pairs(d),
        "models": _nested(d),
        "principals": _nested(d),
        "events": _pairs(d),
        "searches": _pairs(d),
        "applies": _pairs(d),
    }
    return {
        "audited": audited,
        "misses": misses,
        "cutoff": cutoff,
        "tombstoned": tombstoned,
        "acked": acked,
        "cap": cap,
        **census,
    }


def answer_drawn(c: dict[str, Any]) -> dict[str, Any]:
    """The four answers of one drawn input."""
    return {
        "actors": answer_actors(c),
        "post": answer_post(
            {"stamps": [m[0] for m in c["misses"]], "cutoff": c["cutoff"]}
        ),
        "silent": answer_silent(c),
        "recent": answer_recent({**c, "acked": c["acked"] or []}),
    }


def sweep_digest() -> str:
    d = _Draw(SWEEP_SEED)
    digest = hashlib.sha256()
    for _ in range(SWEEP_COUNT):
        out = answer_drawn(draw_case(d))
        digest.update((dumps_line(out) + "\n").encode("ascii"))
    return digest.hexdigest()


# ---------------------------------------------------------------------------
# the file
# ---------------------------------------------------------------------------


def generate() -> dict[str, bytes]:
    _CASES.clear()
    _cases()
    rows = [{**c, **ANSWERS[c["k"]](c)} for c in _CASES]
    sweep = {
        "k": "sweep",
        "seed": SWEEP_SEED,
        "count": SWEEP_COUNT,
        "sha256": sweep_digest(),
    }
    header = {"fixture": "health_stats_rollups", "count": len(rows)}
    return {"health_stats_rollups.jsonl": jsonl([header, *rows, sweep])}
