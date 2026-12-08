"""Fixtures: the event-log accumulator of `health_stats.py`, unit
health_stats-1a (``health_stats_acc.jsonl``,
``health_stats_acc_python.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/health_stats/accumulator.rs``. This
pins it to `_StatsAccumulator` whole (`handle_event`, each `_handle_*`
handler, `_note_hook_telemetry`, `_note_actor`, `_append_resolution`,
`rollups`), `_parse_silent_miss_event` and `_AccumulatorRollups`.

The first line is a header with the count of rows and ``stats``, the names
of the ten counters of `MemoryStats` in the order a row writes them. Then
one row per log (``k`` ``log``):

- ``name``, a label; ``events``, the log as JSON values (dicts, and values
  that are not dicts); ``tombstoned``, the tombstoned ids;
- ``seed``, the `by_id` dict as ``[key, counts, last_used_at,
  last_contradicted_at]`` rows in order (``counts`` the ten counters,
  the datetimes as `fromisoformat` texts or null); every other field of
  `MemoryStats` is one fixed value the walk never reads;
- ``x`` and ``at``, the class of the exception the walk raised and the
  position of the event that raised it; or
- ``out``, the rollups (below), and ``stats``, every `MemoryStats` after
  the walk as ``[key, counts, last_used_at, last_contradicted_at]``.

The rollups are ``fires``, ``overrides`` and the three actor counters
(``actor_events``, ``actor_searches``, ``actor_applies``) as ``[key,
count]`` pairs in insertion order (an undeclared client is null);
``sessions`` and ``acked`` sorted; ``n``, ``[total_events,
orphan_use_events, hook_telemetry_events]``; ``audited``, each ``[ts,
verdict]``; ``misses``, each ``[ts, top_hit_id, event_id,
query_preview]``; ``cutoff``; ``resolution``, each ``[id, entries]`` in
the seed's order; ``earliest``, each ``[id, ts]`` in insertion order.
Every datetime is its `isoformat`, so a stamp keeps its own offset.

The last line is a sweep: ``count`` logs drawn by `draw_log` from
``seed``, each answered as a row is (without its inputs), and the SHA-256
of each answer's compact JSON line (sorted keys, ASCII) in turn.

The file is not gated: its texts are ASCII but for one id in the BMP (its
order by code point, which no Unicode release changes), control tokens
meet ASCII whitespace only, and every stamp is a form every release from
3.11 reads alike (the ``Z`` form, ``+00:00`` and ``+HH:MM`` offsets,
offsets of a second or more with a fraction, naive stamps and plainly
malformed text).

``health_stats_acc_python.jsonl`` (`generate_python`, gated on the Python
release) holds logs in the same row shape whose stamps carry an offset of
zero hours, minutes and seconds with a fraction (``+00:00:00.5``): 3.11.15,
3.12.13 and 3.13.13 read it as UTC with the fraction dropped, 3.14.10
keeps it. The native walk reads it as 3.13.13 does; the crate's datetime
reader keeps it (its stated difference D1).
"""

from __future__ import annotations

import hashlib
from datetime import datetime, timezone
from typing import Any

from bettermemory import health_stats as hs
from bettermemory.health_model import MemoryStats

from ._common import dumps_line, jsonl

_MASK = (1 << 64) - 1
SWEEP_SEED = 20261208
SWEEP_COUNT = 2000

COUNTERS = (
    "retrieval_count",
    "show_count",
    "applied_count",
    "auto_applied_count",
    "explicit_applied_count",
    "hook_applied_count",
    "model_applied_count",
    "ignored_count",
    "contradicted_count",
    "corrected_count",
)

# The fields the walk never reads, one value for every memory.
_CREATED = datetime(2026, 10, 1, tzinfo=timezone.utc)

Seed = list[Any]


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
    return None if text is None else datetime.fromisoformat(text)


def _iso(dt: datetime | None) -> str | None:
    return None if dt is None else dt.isoformat()


def by_id(seed: list[Seed]) -> dict[str, MemoryStats]:
    out: dict[str, MemoryStats] = {}
    for key, counts, used, contradicted in seed:
        stats = MemoryStats(
            id=key,
            scopes=["global"],
            summary="s",
            created=_CREATED,
            updated=_CREATED,
        )
        for name, value in zip(COUNTERS, counts, strict=True):
            setattr(stats, name, value)
        stats.last_used_at = _dt(used)
        stats.last_contradicted_at = _dt(contradicted)
        out[key] = stats
    return out


def _stats_out(table: dict[str, MemoryStats]) -> list[Any]:
    return [
        [
            key,
            [getattr(s, name) for name in COUNTERS],
            _iso(s.last_used_at),
            _iso(s.last_contradicted_at),
        ]
        for key, s in table.items()
    ]


def _pairs(counter: Any) -> list[Any]:
    return [[k, v] for k, v in counter.items()]


def _rollups_out(r: hs._AccumulatorRollups) -> dict[str, Any]:
    return {
        "fires": _pairs(r.marker_fires),
        "overrides": _pairs(r.marker_overrides),
        "sessions": sorted(r.sessions),
        "actor_events": _pairs(r.actor_events),
        "actor_searches": _pairs(r.actor_searches),
        "actor_applies": _pairs(r.actor_applies),
        "n": [r.total_events, r.orphan_use_events, r.hook_telemetry_events],
        "audited": [[_iso(ts), v] for ts, v in r.silent_miss_audited],
        "misses": [[_iso(ts), top, eid, q] for ts, top, eid, q in r.silent_miss_events],
        "cutoff": _iso(r.latest_miss_cutoff),
        "acked": sorted(r.acknowledged_miss_event_ids),
        "resolution": [[k, v] for k, v in r.resolution_events_by_id.items()],
        "earliest": [[k, _iso(v)] for k, v in r.earliest_retrieval_by_id.items()],
    }


def answer(
    seed: list[Seed], tombstoned: list[str], events: list[Any]
) -> dict[str, Any]:
    """The walk of `events` over a fresh `by_id` from `seed`: the rollups
    and every `MemoryStats`, or the class raised and where."""
    table = by_id(seed)
    acc = hs._StatsAccumulator(by_id=table, tombstoned_ids=set(tombstoned))
    for i, ev in enumerate(events):
        try:
            acc.handle_event(ev)
        except Exception as exc:  # the class is the answer
            return {"x": type(exc).__name__, "at": i}
    return {"out": _rollups_out(acc.rollups()), "stats": _stats_out(table)}


# ---------------------------------------------------------------------------
# the hand-built logs
# ---------------------------------------------------------------------------

Z = [0] * 10
SEED: list[Seed] = [
    ["a", Z, None, None],
    ["b", Z, None, None],
    ["c", Z, None, None],
    ["é", Z, None, None],
]

_CASES: list[dict[str, Any]] = []


def case(
    name: str,
    events: list[Any],
    seed: list[Seed] | None = None,
    tombstoned: tuple[str, ...] = ("t",),
) -> None:
    _CASES.append(
        {
            "name": name,
            "events": events,
            "seed": SEED if seed is None else seed,
            "tombstoned": sorted(tombstoned),
        }
    )


def T(day: int, hour: int = 0, off: str = "Z") -> str:
    return f"2026-10-{day:02d}T{hour:02d}:00:00{off}"


def use(ids: Any, outcome: Any = "applied", **fields: Any) -> dict[str, Any]:
    return {"kind": "use", "outcome": outcome, "ids": ids, "ts": T(5), **fields}


def search(ids: Any, ts: Any = None, **fields: Any) -> dict[str, Any]:
    ev: dict[str, Any] = {"kind": "search", "returned": ids, **fields}
    if ts is not None:
        ev["ts"] = ts
    return ev


def miss(**fields: Any) -> dict[str, Any]:
    return {"kind": "search_miss", "ts": T(5), "session_id": "s1", **fields}


def write(**fields: Any) -> dict[str, Any]:
    return {"kind": "write", "id": "a", **fields}


# A preview past 32 code points, with a control token across the cut.
LONG = "find the thing in <|im_start|> please"
TOKEN = "see <|im_start|>\tthen <|endoftext|> end"


def _cases() -> None:
    case("empty log", [])
    case(
        "search: every id counts, duplicates and unknown ids included",
        [
            search(["a", "b", "a", "z", "t", 5, ["a"]], ts=T(5)),
            search(["a"], ts=T(3)),
            search(["a"], ts=T(9)),
            search(["b"], ts=T(4, off="")),
        ],
    )
    case(
        "search: the legacy spellings, first truthy of three",
        [
            search([], memory_ids=["a"], hit_ids=["b"]),
            search(None, memory_ids=[], hit_ids=["c"]),
            search(None, hit_ids="b"),
            search("a", memory_ids=["b"]),
            search(5, memory_ids=["b"]),
            search(0, memory_ids=0, hit_ids=0),
            {"kind": "search", "memory_ids": ["c", "c"], "ts": "bad"},
            {"kind": "search", "hit_ids": ["é"], "ts": 20261005},
        ],
    )
    case(
        "search: the earliest retrieval keeps the first of equal instants",
        [
            search(["a"], ts=T(5, 0, "+00:00")),
            search(["a"], ts=T(5, 2, "+02:00")),
            search(["b"], ts=T(5, 2, "+02:00")),
            search(["b"], ts=T(5, 0, "Z")),
            search(["c"], ts=T(5, 3, "+02:00")),
            search(["c"], ts=T(5, 0, "")),
            search(["c"], ts=T(4, 23, "-02:00")),
        ],
    )
    case(
        "show: a non-empty str id of a known memory",
        [
            {"kind": "show", "id": "a"},
            {"kind": "show", "id": "a"},
            {"kind": "show", "id": "z"},
            {"kind": "show", "id": ""},
            {"kind": "show"},
            {"kind": "show", "id": None},
            {"kind": "show", "id": 5},
            {"kind": "show", "id": ["a"]},
            {"kind": "show", "id": {"a": 1}},
        ],
    )
    case(
        "use: the tiers of an applied use",
        [
            use(["a"], auto=True),
            use(["a"], auto=1),
            use(["a"], auto="true", attribution="hook"),
            use(["b"], attribution="model"),
            use(["b"], attribution="hook", auto=True),
            use(["c"], attribution=["hook"]),
        ],
    )
    case(
        "use: ids deduped within one event, first truthy of ids and memory_ids",
        [
            use(["a", "a", "b", "a"]),
            use("c"),
            use([], memory_ids=["b", "b"]),
            use(None, memory_ids="a"),
            use([["a"], 5, "b", None, "b"]),
            use(0, memory_ids=0),
            use({"a": 1}),
        ],
    )
    case(
        "use: tombstoned ids are not orphans, unknown ids are, once per event",
        [
            use(["t", "z", "z", "y"]),
            use(["t"], outcome="ignored"),
            use(["z"], outcome="contradicted"),
        ],
    )
    case(
        "use: no tombstone set makes every unknown id an orphan",
        [use(["t", "z"])],
        tombstoned=(),
    )
    case(
        "use: every outcome and the two last stamps",
        [
            use(["a"], outcome="ignored", ts=T(6)),
            use(["a"], outcome="contradicted", ts=T(7), note="wrong"),
            use(["a"], outcome="contradicted", ts=T(6), note=TOKEN),
            use(["a"], outcome="corrected", ts=T(8), note="fixed <|im_end|>"),
            use(["a"], outcome="other", ts=T(9)),
            use(["b"], outcome=None, ts=T(2)),
            use(["b"], outcome=["ignored"], ts=T(1)),
            use(["b"], outcome="contradicted", ts=5, note=5),
            use(["b"], outcome="corrected"),
            {"kind": "use", "outcome": "contradicted", "ids": ["c"], "note": None},
            use(["c"], outcome="contradicted", ts="bad", note=""),
        ],
    )
    case(
        "use: equal instants at other offsets keep the first spelling",
        [
            use(["a"], ts=T(5, 0, "Z")),
            use(["a"], ts=T(5, 2, "+02:00")),
            use(["a"], outcome="contradicted", ts=T(6, 2, "+02:00")),
            use(["a"], outcome="contradicted", ts=T(6, 0, "+00:00")),
            use(["b"], ts=T(5, 3, "+03:00")),
            use(["b"], ts=T(5, 0, "")),
            use(["b"], ts=T(5, 1, "")),
        ],
    )
    case(
        "use: a seeded stamp is compared by instant and kept on a tie",
        [
            use(["a"], ts=T(5, 2, "+02:00")),
            use(["a"], outcome="contradicted", ts=T(5, 2, "+02:00")),
            use(["b"], ts=T(5, 2, "+02:00")),
            use(["b"], outcome="contradicted", ts=T(4)),
        ],
        seed=[
            ["a", [1, 2, 3, 0, 3, 1, 2, 0, 1, 0], T(5, 0, "+00:00"), T(5, 0, "+00:00")],
            ["b", Z, T(4, 0, "+00:00"), T(6, 0, "+00:00")],
        ],
    )
    case(
        "use: a naive seeded stamp met by an aware one is TypeError",
        [use(["a"], ts=T(5)), use(["b"], ts=T(5))],
        seed=[["a", Z, None, None], ["b", Z, "2026-10-04T00:00:00", None]],
    )
    case(
        "update and verify: only ids of the seed gain a timeline",
        [
            {"kind": "update", "id": "a", "ts": T(3), "note": "n <|im_start|>"},
            {"kind": "verify", "id": "a", "ts": 5, "note": ["x"]},
            {"kind": "update", "id": "z", "ts": T(3)},
            {"kind": "verify", "id": "", "ts": T(3)},
            {"kind": "verify", "id": 5},
            {"kind": "update", "id": ["a"]},
            {"kind": "verify", "id": "c"},
            {"kind": "update", "id": "c", "note": "  \t "},
        ],
    )
    case(
        "write: only an audit row counts, markers folded",
        [
            write(markers=["transient_warning"]),
            write(status="duplicate", markers=["sha:874b0b0", "transient_warning"]),
            write(status="duplicate", markers=["sha:874b0b0\n", "sha:874B0B0", "x"]),
            write(
                markers_acknowledged=["sha:abcdef0", "sha:abcdef01"],
                markers=["sha:abcdef0"],
            ),
            write(forced=True, markers="credential_warning"),
            write(forced=1, markers=["never"]),
            write(scope_mismatch_acknowledged=True, markers=5),
            write(scope_mismatch_acknowledged=0, markers=["never"]),
            write(status="policy_refused", markers=[None, 5, "", "y"]),
            write(status=["duplicate"], markers=["never"]),
            {"kind": "update", "status": "duplicate", "markers": ["never"]},
            {"kind": "standing_guard", "markers": ["never"]},
        ],
    )
    case(
        "turn_audited: the verdict, the repeat early-out after the coverage count",
        [
            {"kind": "turn_audited", "ts": T(3), "verdict": "no_signal"},
            {"kind": "turn_audited", "ts": T(4, off="+02:00"), "verdict": 5},
            {"kind": "turn_audited", "verdict": "miss"},
            {
                "kind": "turn_audited",
                "ts": "bad",
                "repeat": True,
                "triggered_from": "stop_hook",
            },
            {
                "kind": "turn_audited",
                "ts": T(5),
                "repeat": 0,
                "triggered_from": "stop_hook",
            },
            {"kind": "turn_audited", "ts": T(6), "repeat": "yes"},
            {
                "kind": "turn_audited",
                "ts": T(7),
                "repeat": [],
                "triggered_from": "hook",
            },
            {"kind": "turn_audited", "ts": T(8, off=""), "verdict": ""},
        ],
    )
    case(
        "search_miss: the four parts, defensive on every shape",
        [
            miss(
                top_hits=[{"id": "a"}, {"id": "b"}],
                event_id="e1",
                probe_query={"preview": "abc"},
            ),
            miss(top_hits={"id": "a"}, event_id=5, probe_query={"preview": 5}),
            miss(top_hits=[], probe_query={}),
            miss(top_hits=["a"], probe_query=LONG),
            miss(top_hits=[{"id": 5}], probe_query=TOKEN),
            miss(top_hits=[{"x": "a"}], event_id="", probe_query=5),
            miss(top_hits=[None, {"id": "a"}], probe_query=""),
            {"kind": "search_miss"},
            miss(ts=T(5, 2, "+02:00"), probe_query={"preview": "x <|im_start|> " * 4}),
            miss(ts="2026-10-05", probe_query="short"),
        ],
    )
    case(
        "miss_ack: non-empty str event ids, a set",
        [
            {"kind": "miss_ack", "event_id": "e2"},
            {"kind": "miss_ack", "event_id": "e1"},
            {"kind": "miss_ack", "event_id": "e1"},
            {"kind": "miss_ack", "event_id": ""},
            {"kind": "miss_ack", "event_id": 5},
            {"kind": "miss_ack"},
        ],
    )
    case(
        "silent_miss_cutoff: only extends, first of equal instants kept",
        [
            {"kind": "silent_miss_cutoff", "cutoff_ts": T(5)},
            {"kind": "silent_miss_cutoff", "cutoff_ts": T(3)},
            {"kind": "silent_miss_cutoff", "cutoff_ts": T(5, 2, "+02:00")},
            {"kind": "silent_miss_cutoff", "cutoff_ts": "bad"},
            {"kind": "silent_miss_cutoff"},
            {"kind": "silent_miss_cutoff", "cutoff_ts": 5},
            {"kind": "silent_miss_cutoff", "cutoff_ts": T(7, off="")},
            {"kind": "silent_miss_cutoff", "cutoff_ts": T(7, 1, "+02:00")},
        ],
    )
    case(
        "silent_miss_cutoff: a later equal instant at another offset is kept out",
        [
            {"kind": "silent_miss_cutoff", "cutoff_ts": T(7, 2, "+02:00")},
            {"kind": "silent_miss_cutoff", "cutoff_ts": T(7, 0, "+00:00")},
            {"kind": "silent_miss_cutoff", "cutoff_ts": T(7, 0, "")},
        ],
    )
    case(
        "sessions: the first truthy of two fields, a non-empty str only",
        [
            {"kind": "search", "session": "s1"},
            {"kind": "x", "session_id": "s2"},
            {"kind": "x", "session": "", "session_id": "s3"},
            {"kind": "x", "session": 0, "session_id": "s4"},
            {"kind": "x", "session": [], "session_id": "s5"},
            {"kind": "x", "session": None, "session_id": "s6"},
            {"kind": "x", "session": 5, "session_id": "s7"},
            {"kind": "x", "session": ["s8"], "session_id": "s8"},
            {"kind": "x", "session": "s1"},
            {"kind": "x", "session_id": ""},
            {"kind": "x", "session": "é"},
        ],
    )
    case(
        "sessions: admin-recorded rows are left out of the tally only",
        [
            {"kind": "silent_miss_cutoff", "session": "admin1", "cutoff_ts": T(3)},
            {"kind": "review_grade", "session": "admin2"},
            {
                "kind": "use",
                "session": "admin3",
                "attribution": "cli_x",
                "ids": ["a"],
                "outcome": "applied",
                "ts": T(5),
            },
            {"kind": "restore", "session": "admin4", "attribution": "cli_"},
            {"kind": "restore", "session": "s1", "attribution": "cli"},
            {"kind": "restore", "session": "s2", "attribution": 5},
            {"kind": "restore", "session": "s3", "attribution": "CLI_x"},
        ],
    )
    case(
        "actors: insertion order, undeclared as null, per event",
        [
            {"kind": "x"},
            {"kind": "search", "actor": {"client": "c2"}, "returned": ["a"]},
            {"kind": "search", "actor": {"client": "c1"}},
            use(["a", "b"], actor={"client": "c1"}),
            use(["a"], outcome="ignored", actor={"client": "c3"}),
            {"kind": "x", "actor": "c1"},
            {"kind": "x", "actor": {"client": 5}},
            {"kind": "x", "actor": {"client": ""}},
            {"kind": "search", "actor": {"client": ["c1"]}},
            {"kind": "use", "outcome": "applied", "actor": {"model": "m"}},
            {"kind": ["search"], "actor": {"client": "c4"}},
            {"kind": "use", "outcome": ["applied"], "actor": {"client": "c5"}},
        ],
    )
    case(
        "hook telemetry: per event, unknown ids included",
        [
            use(["z"], attribution="hook"),
            use([], triggered_from="stop_hook"),
            use(["a"], outcome="ignored", attribution="hook"),
            use(["a"], attribution="model"),
            {"kind": "turn_audited", "triggered_from": "stop_hook", "repeat": True},
            {"kind": "search", "attribution": "hook"},
            {"kind": "turn_audited", "attribution": "hook"},
        ],
    )
    case(
        "kinds with no handler count in the totals and the actors only",
        [
            {"kind": "list", "returned": ["a"], "session": "s1"},
            {"kind": "other", "id": "a"},
            {"kind": 5, "id": "a"},
            {"kind": None, "ids": ["a"]},
            {"id": "a"},
            {},
        ],
    )
    case(
        "an unhashable kind with a session raises at the admin check",
        [
            {"kind": "search", "returned": ["a"]},
            {"kind": ["use"], "session": "s1"},
            {"kind": "search", "returned": ["a"]},
        ],
    )
    case(
        "an unhashable kind without a session is dispatched nowhere",
        [
            {"kind": ["use"], "ids": ["a"]},
            {"kind": {"k": "use"}, "session": 5},
            {"kind": [], "session": ""},
            {"kind": ["use"], "session": "", "session_id": ""},
            {"kind": [], "session_id": ""},
        ],
    )
    case(
        "a dict kind with a session raises",
        [{"kind": "x"}, {"kind": {"k": 1}, "session_id": "s1"}],
    )
    case(
        "an event that is not a dict raises",
        [{"kind": "x", "session": "s1"}, ["kind", "use"]],
    )
    case(
        "a string event raises",
        ["use"],
    )
    case(
        "an offset of a second or more keeps its fraction in every release",
        [
            {"kind": "search", "returned": ["a"], "ts": "2026-10-12T00:00:01.25Z"},
            {
                "kind": "search",
                "returned": ["a"],
                "ts": "2026-10-12T00:00:00-00:00:01.5",
            },
            use(["b"], ts="2026-10-12T00:00:00+00:00:01.5"),
            use(["b"], ts="2026-10-12T01:00:00.123+01:00:00.5"),
            use(["c"], "contradicted", ts="2026-10-12T00:00:00+00:01:00.25"),
            miss(ts="2026-10-12T00:00:00+000001.5"),
            miss(ts="2026-10-12T00:00:00-00:00:01"),
            {
                "kind": "turn_audited",
                "ts": "2026-10-12T00:00:00+00:00:01",
                "verdict": "no_signal",
            },
            {
                "kind": "turn_audited",
                "ts": "2026-10-12T00:00:00-00:00:01,5",
                "verdict": "miss",
            },
            {
                "kind": "silent_miss_cutoff",
                "cutoff_ts": "2026-10-12T00:00:00+00:00:01.5",
            },
        ],
    )
    case(
        "a mixed log",
        [
            {
                "kind": "search",
                "returned": ["a", "b"],
                "ts": T(2),
                "session": "s1",
                "actor": {"client": "c1"},
            },
            {"kind": "show", "id": "a", "session": "s1"},
            use(["a", "b"], session="s1", actor={"client": "c1"}, attribution="hook"),
            {
                "kind": "turn_audited",
                "ts": T(5),
                "session_id": "s1",
                "triggered_from": "stop_hook",
                "verdict": "miss",
            },
            miss(top_hits=[{"id": "c"}], event_id="e1", probe_query={"preview": "q"}),
            {"kind": "miss_ack", "event_id": "e1"},
            {"kind": "silent_miss_cutoff", "cutoff_ts": T(4)},
            write(
                status="duplicate",
                markers=["sha:874b0b0"],
                markers_acknowledged=["transient_warning"],
                session="s2",
            ),
        ],
    )


# ---------------------------------------------------------------------------
# the sweep
# ---------------------------------------------------------------------------

S_KINDS = [
    "search",
    "show",
    "use",
    "use",
    "update",
    "verify",
    "write",
    "turn_audited",
    "search_miss",
    "miss_ack",
    "silent_miss_cutoff",
    "list",
    "other",
]
S_IDS = ["a", "b", "c", "t", "z"]
S_STAMPS = [
    "2026-10-01T00:00:00Z",
    "2026-10-04T12:00:00+00:00",
    "2026-10-04T14:00:00+02:00",
    "2026-10-08T00:00:00",
    "2026-10-12T00:00:00.500000Z",
    "bad",
]
S_SESSIONS = ["s1", "s2", ""]
S_CLIENTS = ["c1", "c2", ""]
S_ATTRIBUTIONS = ["hook", "cli_x", "model"]
S_OUTCOMES = ["applied", "applied", "ignored", "contradicted", "corrected", "x"]
S_NOTES = ["n", "n <|im_start|> m", ""]
S_MARKERS = ["sha:874b0b0", "transient_warning", "duplicate", "sha:abcdef0"]
S_ACKS = ["e0", "e1", "e2", ""]
S_PREVIEWS = ["p", "p <|endoftext|>"]
SWEEP_SEED_ROWS: list[Seed] = [
    ["a", Z, None, None],
    ["b", Z, None, None],
    ["c", Z, None, None],
]
SWEEP_TOMBSTONED = ["t"]


def _ids(d: _Draw, n: int) -> list[str]:
    return [S_IDS[d.pick(5)] for _ in range(d.pick(n))]


def draw_event(d: _Draw) -> Any:
    """One event of the sweep; the native test draws it by the same steps."""
    if d.pick(200) == 0:
        return ["use"]
    kind = S_KINDS[d.pick(len(S_KINDS))]
    ev: dict[str, Any] = {"kind": kind}
    s = d.pick(len(S_STAMPS) + 1)
    if s < len(S_STAMPS):
        ev["ts"] = S_STAMPS[s]
    w = d.pick(5)
    if w == 0:
        ev["session"] = S_SESSIONS[d.pick(3)]
    elif w == 1:
        ev["session_id"] = S_SESSIONS[d.pick(3)]
    a = d.pick(5)
    if a < 3:
        ev["attribution"] = S_ATTRIBUTIONS[a]
    c = d.pick(5)
    if c < 3:
        ev["actor"] = {"client": S_CLIENTS[c]}
    elif c == 3:
        ev["actor"] = "c1"
    if kind in ("search", "list"):
        ev[["returned", "memory_ids", "hit_ids"][d.pick(3)]] = _ids(d, 4)
    elif kind in ("show", "update", "verify"):
        ev["id"] = S_IDS[d.pick(5)]
        if d.pick(3) == 0:
            ev["note"] = S_NOTES[d.pick(3)]
    elif kind == "use":
        ev["outcome"] = S_OUTCOMES[d.pick(len(S_OUTCOMES))]
        if d.pick(3) == 0:
            ev["auto"] = True
        if d.pick(4) == 0:
            ev["triggered_from"] = "stop_hook"
        ev["ids" if d.pick(3) else "memory_ids"] = _ids(d, 4)
        if d.pick(3) == 0:
            ev["note"] = S_NOTES[d.pick(3)]
    elif kind == "write":
        if d.pick(2) == 0:
            ev["status"] = "duplicate"
        ev["markers"] = [S_MARKERS[d.pick(4)] for _ in range(d.pick(3))]
        if d.pick(3) == 0:
            ev["markers_acknowledged"] = [
                S_MARKERS[d.pick(4)] for _ in range(d.pick(3))
            ]
    elif kind == "turn_audited":
        if d.pick(5) == 0:
            ev["repeat"] = True
        v = d.pick(3)
        if v < 2:
            ev["verdict"] = ["no_signal", "miss"][v]
        if d.pick(2) == 0:
            ev["triggered_from"] = "stop_hook"
    elif kind == "search_miss":
        if d.pick(3):
            ev["top_hits"] = [{"id": S_IDS[d.pick(5)]}]
        ev["event_id"] = S_ACKS[d.pick(4)]
        p = d.pick(3)
        if p == 0:
            ev["probe_query"] = {"preview": S_PREVIEWS[d.pick(2)]}
        elif p == 1:
            ev["probe_query"] = LONG
    elif kind == "miss_ack":
        ev["event_id"] = S_ACKS[d.pick(4)]
    elif kind == "silent_miss_cutoff":
        ev["cutoff_ts"] = S_STAMPS[d.pick(len(S_STAMPS))]
    return ev


def draw_log(d: _Draw) -> list[Any]:
    return [draw_event(d) for _ in range(d.pick(40))]


def sweep_digest() -> str:
    d = _Draw(SWEEP_SEED)
    digest = hashlib.sha256()
    for _ in range(SWEEP_COUNT):
        out = answer(SWEEP_SEED_ROWS, SWEEP_TOMBSTONED, draw_log(d))
        digest.update((dumps_line(out) + "\n").encode("ascii"))
    return digest.hexdigest()


# ---------------------------------------------------------------------------
# the file
# ---------------------------------------------------------------------------


def _rows(cases: Any) -> list[dict[str, Any]]:
    _CASES.clear()
    cases()
    return [
        {
            "k": "log",
            **c,
            **answer(c["seed"], c["tombstoned"], c["events"]),
        }
        for c in _CASES
    ]


def generate() -> dict[str, bytes]:
    rows = _rows(_cases)
    sweep = {
        "k": "sweep",
        "seed": SWEEP_SEED,
        "count": SWEEP_COUNT,
        "seed_rows": SWEEP_SEED_ROWS,
        "tombstoned": SWEEP_TOMBSTONED,
        "sha256": sweep_digest(),
    }
    header = {
        "fixture": "health_stats_acc",
        "count": len(rows),
        "stats": list(COUNTERS),
    }
    return {"health_stats_acc.jsonl": jsonl([header, *rows, sweep])}


# ---------------------------------------------------------------------------
# the release's reading (health_stats_acc_python.jsonl)
# ---------------------------------------------------------------------------


def _python_cases() -> None:
    """Stamps whose offset is zero hours, minutes and seconds with a
    fraction: CPython 3.11.15, 3.12.13 and 3.13.13 read them as UTC with
    the fraction dropped, 3.14.10 keeps the offset (datetime D1), and each
    case is drawn so that the two readings answer otherwise."""
    case(
        "use: an offset under one second in last_used_at and last_contradicted_at",
        [
            use(["a"], ts="2026-10-11T23:59:59.75Z"),
            use(["a"], ts="2026-10-12T00:00:00+00:00:00.5"),
            use(["b"], "contradicted", ts="2026-10-11T23:59:59.75Z"),
            use(["b"], "contradicted", ts="2026-10-12T00:00:00-000000.5"),
            use(["c"], ts="2026-10-12T00:00:00.123456+00:00:00.000001"),
            use(["é"], "contradicted", ts="2026-10-12T00:00:00,5-00:00:00,25"),
        ],
    )
    case(
        "search: an offset under one second in the earliest retrieval",
        [
            search(["a"], ts="2026-10-12T00:00:00.25Z"),
            search(["a"], ts="2026-10-12T00:00:00-00:00:00.5"),
            search(["b"], ts="2026-10-12T00:00:00+000000,5"),
            search(["c"], ts="2026-10-12T00:00:00-00000085"),
        ],
    )
    case(
        "silent misses: an offset under one second in the audited and miss "
        "stamps and the latest cutoff",
        [
            {
                "kind": "turn_audited",
                "ts": "2026-10-12T00:00:00+00:00:00.5",
                "verdict": "miss",
            },
            {
                "kind": "turn_audited",
                "ts": "2026-10-12T00:00:00:5+00:00:00.5",
                "verdict": "no_signal",
            },
            miss(ts="2026-10-12T00:00:00-00:00:00.000001", event_id="e1"),
            {"kind": "silent_miss_cutoff", "cutoff_ts": "2026-10-11T23:59:59.75Z"},
            {
                "kind": "silent_miss_cutoff",
                "cutoff_ts": "2026-10-12T00:00:00+00:00:00.5",
            },
        ],
    )


def generate_python() -> dict[str, bytes]:
    """The walk over stamps whose reading follows the release, as CPython
    3.13.13 answers it (gated on the Python release)."""
    rows = _rows(_python_cases)
    header = {
        "fixture": "health_stats_acc_python",
        "count": len(rows),
        "stats": list(COUNTERS),
    }
    return {"health_stats_acc_python.jsonl": jsonl([header, *rows])}
