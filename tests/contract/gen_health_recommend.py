"""Fixtures: health's recommendations (``health_recommend.jsonl``), what
`health_recommend._compute_recommendations` distills from a finished
`HealthReport`: each kind in `RECOMMENDATION_KINDS` order where its bucket
crosses its floor, its summary and action texts, its count, its capped
ids, the typo scopes joined into ``scope`` and the unread causes named and
remedied.

The native build reads them in
``native/crates/bettermemory-core/tests/golden_health_recommend.rs``.

The first line is a header with the count of rows, the two caps, the kinds
and `_UNREAD_REMEDIES` as ``[cause, remedy]`` pairs. Then one row per case,
``k`` ``"rec"``, ``case`` its name, ``in`` the buckets the recommendations
read and ``r`` the answer. Only what the recommendations read is spelled;
every other field of the report keeps the constructor's default:

- ``dead_weight``, ``contradicted``: the ids of the `MemoryStats` rows
  (each with no scopes, an empty summary and `D1` for both datetimes);
- ``cold``: `cold_endorsement_memories` as ``min_retrievals``, ``total``
  and the ids of its ``rows``;
- ``drift``: `commit_drift_debt` (absent: None) as ``total_drifted``, the
  ids of its ``rows`` (`CommitDriftRow` with no scopes, an empty summary,
  no verify and no commits), ``unread``, ``unread_causes`` (pairs, in
  insertion order) and ``unread_ids``;
- ``cross``: the groups of `cross_repo_drift` (absent: None), each spelled
  as ``drift`` is;
- ``provenance``: `provenance` (absent: None) as ``unaccounted_total`` and
  the ids of its ``unaccounted`` rows (`ProvenanceRow` with no scopes, an
  empty summary and `D1`);
- ``rare_scopes``: the texts.

Every text is a `_common.text_field`. ``r`` is each recommendation's
`to_dict` in order, its texts as text fields and ``count`` as decimal text.
The port's `Recommendation.count` is an `i64`: a row whose answer holds a
count past it is one the port declines (`NotPorted`), the reference's
answer kept.

The last two lines are sweeps drawn with `gen_health_model`'s `_Draw` from
their ``seed``, each the SHA-256 of one line per draw:
``json.dumps([r.to_dict() for r in recommendations])``, or ``NotPorted``
where a count passes `i64` (the reduction the port's decline is held to;
``declined`` counts them). ``report``: ``count`` reports by
`gen_health_model.draw_report`, the pools of the report model's own sweep.
``buckets``: ``count`` sets of buckets by `draw_buckets` below, spelled as
the rows are and built the same way, with lists past the cap, repeated ids
and causes and counts around each floor.

No answer depends on the interpreter, its Unicode tables or the platform:
the texts are f-strings of ints and given texts, sorted by code point, and
``json.dumps`` escapes every non-ASCII code point, so the file is not
gated.
"""

from __future__ import annotations

import hashlib
import json
from typing import Any

from bettermemory import health_model as hm
from bettermemory import health_recommend as hr

from ._common import jsonl, text_field
from .gen_health_model import (
    _CAUSE_VALUES,
    _TEXTS,
    D1,
    I64_MAX,
    I64_MIN,
    _Draw,
    _opt_text,
    _pairs,
    _texts,
    draw_count,
    draw_report,
)

REPORT_SEED = 20261128
REPORT_COUNT = 2000
BUCKETS_SEED = 20261129
BUCKETS_COUNT = 5000


def _memory(ident: str) -> hm.MemoryStats:
    return hm.MemoryStats(id=ident, scopes=[], summary="", created=D1, updated=D1)


def _drift_row(ident: str) -> hm.CommitDriftRow:
    return hm.CommitDriftRow(
        id=ident, scopes=[], summary="", last_verified_at=None, commits_since_verify=0
    )


def _debt_fields(c: dict[str, Any]) -> dict[str, Any]:
    return {
        "rows": [_drift_row(i) for i in c.get("rows", [])],
        "total_drifted": c.get("total_drifted", 0),
        "unread": c.get("unread", 0),
        "unread_causes": dict(c.get("unread_causes", {})),
        "unread_ids": list(c.get("unread_ids", [])),
    }


def _report(c: dict[str, Any]) -> hm.HealthReport:
    """The report a case spells (the module text): defaults elsewhere."""
    r = hm.HealthReport(
        generated_at=D1,
        window_days=30,
        total_active_memories=0,
        total_events=0,
        distinct_sessions=0,
    )
    r.dead_weight = [_memory(i) for i in c.get("dead_weight", [])]
    r.contradicted = [_memory(i) for i in c.get("contradicted", [])]
    if "cold" in c:
        cold = c["cold"]
        r.cold_endorsement_memories = hm.ColdEndorsementMemories(
            min_retrievals=cold["min_retrievals"],
            rows=[_memory(i) for i in cold.get("rows", [])],
            total=cold["total"],
        )
    if "drift" in c:
        r.commit_drift_debt = hm.CommitDriftDebt(
            current_repo="github.com/a/b",
            current_cwd="/w/b",
            **_debt_fields(c["drift"]),
        )
    if "cross" in c:
        groups = [
            hm.CrossRepoDriftGroup(
                repo=f"r{j}", worktree_root=f"/w/{j}", **_debt_fields(g)
            )
            for j, g in enumerate(c["cross"])
        ]
        r.cross_repo_drift = hm.CrossRepoDrift(groups=groups)
    if "provenance" in c:
        p = c["provenance"]
        r.provenance = hm.ProvenanceDebt(
            counts={},
            unaccounted_total=p["unaccounted_total"],
            unaccounted=[
                hm.ProvenanceRow(id=i, scopes=[], summary="", created=D1)
                for i in p.get("unaccounted", [])
            ],
        )
    r.rare_scopes = list(c.get("rare_scopes", []))
    return r


def _debt_in(c: dict[str, Any]) -> dict[str, Any]:
    spelled: dict[str, Any] = {}
    for k, v in c.items():
        if k in ("rows", "unread_ids"):
            spelled[k] = _texts(v)
        elif k == "unread_causes":
            spelled[k] = _pairs(v)
        else:
            spelled[k] = v
    return spelled


def _case_in(c: dict[str, Any]) -> dict[str, Any]:
    spelled: dict[str, Any] = {}
    for k, v in c.items():
        if k in ("dead_weight", "contradicted", "rare_scopes"):
            spelled[k] = _texts(v)
        elif k == "cold":
            spelled[k] = {**v, "rows": _texts(v.get("rows", []))}
        elif k == "drift":
            spelled[k] = _debt_in(v)
        elif k == "cross":
            spelled[k] = [_debt_in(g) for g in v]
        elif k == "provenance":
            spelled[k] = {**v, "unaccounted": _texts(v.get("unaccounted", []))}
        else:
            raise KeyError(k)
    return spelled


def _rec_out(r: hm.Recommendation) -> dict[str, Any]:
    d = r.to_dict()
    return {
        **text_field("kind", d["kind"]),
        **text_field("summary", d["summary"]),
        **text_field("action", d["action"]),
        "count": str(d["count"]),
        "memory_ids": _texts(d["memory_ids"]),
        **_opt_text("scope", d["scope"]),
    }


def _ids(prefix: str, n: int) -> list[str]:
    return [f"{prefix}{j}" for j in range(n)]


def _cold(total: int, rows: list[str], min_retrievals: int = 30) -> dict[str, Any]:
    return {"min_retrievals": min_retrievals, "total": total, "rows": rows}


def _unread(
    n: int, causes: dict[str, int], ids: list[str], **kw: Any
) -> dict[str, Any]:
    return {"unread": n, "unread_causes": causes, "unread_ids": ids, **kw}


_ALL_FIVE = {"timeout": 1, "shallow": 1, "over_budget": 1, "error": 1, "call_budget": 1}
_FULL: dict[str, Any] = {
    "dead_weight": _ids("d", 3),
    "contradicted": ["c0"],
    "cold": _cold(3, _ids("e", 3)),
    "drift": _unread(2, {"timeout": 1, "error": 1}, ["b", "a"], total_drifted=3),
    "cross": [_unread(1, {"shallow": 1}, ["g"], total_drifted=9)],
    "provenance": {"unaccounted_total": 1, "unaccounted": ["p0"]},
    "rare_scopes": ["projets:x"],
}

_CASES: list[tuple[str, dict[str, Any]]] = [
    ("every bucket at its default", {}),
    ("every kind at once, in order", _FULL),
    (
        "every kind one short of its floor",
        {
            "dead_weight": _ids("d", 2),
            "cold": _cold(2, _ids("e", 2)),
            "drift": _unread(0, {"timeout": 3}, ["a"], total_drifted=2),
            "cross": [_unread(0, {}, [], total_drifted=40)],
            "provenance": {"unaccounted_total": 0, "unaccounted": ["p0"]},
        },
    ),
    # dead weight: three and over
    ("dead weight of two", {"dead_weight": ["a", "b"]}),
    ("dead weight of three", {"dead_weight": ["a", "b", "c"]}),
    ("dead weight of ten", {"dead_weight": _ids("d", 10)}),
    ("dead weight of eleven", {"dead_weight": _ids("d", 11)}),
    ("dead weight of 25, ids repeated", {"dead_weight": ["x"] * 13 + _ids("d", 12)}),
    ("dead weight ids odd", {"dead_weight": ["", "é\ud800", "\U0001f600", 'q"\\\n']}),
    # contradicted: one and over
    ("one contradicted", {"contradicted": ["c0"]}),
    ("eleven contradicted", {"contradicted": _ids("c", 11)}),
    ("contradicted ids odd", {"contradicted": ["\ud83d", ""]}),
    # cold endorsements: a total of three and over, whatever the rows
    ("cold total two, rows five", {"cold": _cold(2, _ids("e", 5))}),
    ("cold total three, no rows", {"cold": _cold(3, [])}),
    ("cold total 300, rows twelve", {"cold": _cold(300, _ids("e", 12), 5)}),
    ("cold floor of no retrievals", {"cold": _cold(4, ["e"], 0)}),
    ("cold floor negative", {"cold": _cold(3, ["e"], -7)}),
    ("cold floor at both ends", {"cold": _cold(I64_MAX, _ids("e", 2), I64_MIN)}),
    ("cold floor at the top", {"cold": _cold(3, [], I64_MAX)}),
    ("cold total at the bottom", {"cold": _cold(I64_MIN, ["e"])}),
    ("cold total negative", {"cold": _cold(-3, ["e"])}),
    # drift: a total of three and over at the caller's repo
    ("drift None, groups drifted", {"cross": [{"total_drifted": 40, "rows": ["g"]}]}),
    ("drift two", {"drift": {"total_drifted": 2, "rows": ["a", "b"]}}),
    ("drift three, no rows", {"drift": {"total_drifted": 3}}),
    ("drift 40, rows twelve", {"drift": {"total_drifted": 40, "rows": _ids("r", 12)}}),
    ("drift at the top", {"drift": {"total_drifted": I64_MAX, "rows": ["\ud800"]}}),
    ("drift at the bottom", {"drift": {"total_drifted": I64_MIN, "rows": ["a"]}}),
    # unread: a sum of one and over over the debt and every group
    (
        "unread over the debt only",
        {"drift": _unread(2, {"timeout": 1, "error": 1}, ["b", "a"])},
    ),
    (
        "unread over groups only",
        {
            "cross": [
                _unread(1, {"error": 1}, ["g1"]),
                _unread(2, {"shallow": 2}, ["g2", "g3"]),
            ],
        },
    ),
    (
        "unread over both",
        {
            "drift": _unread(1, {"timeout": 1}, ["a"]),
            "cross": [_unread(1, {"call_budget": 1}, ["b"])],
        },
    ),
    ("cross with no groups, no debt", {"cross": []}),
    (
        "unread zero everywhere, causes and ids kept",
        {
            "drift": _unread(0, {"timeout": 4}, ["a"]),
            "cross": [_unread(0, {"error": 2}, ["b"])],
        },
    ),
    (
        "unread of one bucket, the zero bucket's causes and ids named",
        {
            "drift": _unread(0, {"over_budget": 2}, ["z", "y"]),
            "cross": [_unread(1, {"timeout": 1}, ["x"])],
        },
    ),
    (
        "an id repeated within one bucket",
        {"drift": _unread(3, {"timeout": 3}, ["a", "a", "b", "a"])},
    ),
    (
        "an id repeated across buckets",
        {
            "drift": _unread(2, {"timeout": 2}, ["a", "b"]),
            "cross": [
                _unread(2, {"timeout": 2}, ["b", "c"]),
                _unread(1, {}, ["c", "a", "d"]),
            ],
        },
    ),
    (
        "twelve distinct ids across buckets",
        {
            "drift": _unread(5, {"error": 5}, _ids("u", 5)),
            "cross": [_unread(7, {"error": 7}, _ids("v", 7))],
        },
    ),
    (
        "ten ids taken in the first bucket, a later bucket's causes still added",
        {
            "drift": _unread(10, {}, _ids("m", 10)),
            "cross": [
                _unread(1, {"timeout": 1}, ["x"]),
                _unread(2, {"shallow": 2}, ["y"]),
            ],
        },
    ),
    (
        "ids past the cap with repeats first",
        {
            "drift": _unread(30, {"shallow": 30}, ["a"] * 15 + _ids("u", 15)),
        },
    ),
    (
        "ids short of the cap, counts past it",
        {"drift": _unread(25, {"timeout": 25}, ["a", "b"])},
    ),
    (
        "a cause repeated across buckets adds",
        {
            "drift": _unread(2, {"timeout": 2}, []),
            "cross": [
                _unread(3, {"timeout": 3, "error": 1}, []),
                _unread(1, {"error": 4}, []),
            ],
        },
    ),
    (
        "a zero cause count kept",
        {"drift": _unread(1, {"error": 0, "timeout": 1}, ["a"])},
    ),
    (
        "a negative cause count kept",
        {"drift": _unread(1, {"shallow": -2, "timeout": 3}, ["a"])},
    ),
    (
        "causes summing to zero kept",
        {
            "drift": _unread(1, {"error": 2}, []),
            "cross": [_unread(0, {"error": -2}, [])],
        },
    ),
    (
        "causes sorted by text, not count",
        {
            "drift": _unread(9, {"timeout": 1, "error": 5, "call_budget": 3}, []),
        },
    ),
    ("every known cause, remedied in order", {"drift": _unread(5, _ALL_FIVE, ["a"])}),
    (
        "an unknown cause only: the bare stop",
        {"drift": _unread(1, {"unconfirmed_cut": 1}, ["a"])},
    ),
    (
        "unknown and known causes",
        {
            "drift": _unread(
                4, {"zz": 1, "unconfirmed_cut": 1, "shallow": 1, "a": 1}, []
            ),
        },
    ),
    ("no causes at all", {"drift": _unread(1, {}, ["a"])}),
    ("no causes and no ids", {"cross": [_unread(2, {}, [])]}),
    (
        "a cause one code point off a known one",
        {
            "drift": _unread(3, {"Timeout": 1, "timeout ": 1, "erro": 1}, []),
        },
    ),
    (
        "causes empty and non-ASCII, by code point",
        {
            "drift": _unread(
                5,
                {"\U0001f600": 1, "￿": 1, "": 1, "é\ud800": 1, "Z": 1},
                ["", "é\ud800"],
            ),
        },
    ),
    (
        "a negative total",
        {
            "drift": _unread(2, {"timeout": 2}, ["a"]),
            "cross": [_unread(-5, {"error": 1}, ["b"])],
        },
    ),
    (
        "a total of zero from both signs",
        {
            "drift": _unread(-1, {"timeout": 1}, ["a"]),
            "cross": [_unread(1, {}, ["b"])],
        },
    ),
    (
        "a negative bucket in a positive total",
        {
            "drift": _unread(-1, {"timeout": 1}, ["a"]),
            "cross": [_unread(3, {"error": 3}, ["b"])],
        },
    ),
    (
        "a total at the top",
        {
            "drift": _unread(I64_MAX - 1, {"timeout": I64_MAX - 1}, ["a"]),
            "cross": [_unread(1, {"timeout": 1}, ["b"])],
        },
    ),
    (
        "a total past the top",
        {
            "drift": _unread(I64_MAX, {"timeout": I64_MAX}, ["a"]),
            "cross": [_unread(1, {"timeout": 1}, ["b"])],
        },
    ),
    (
        "a total back under the top",
        {
            "drift": _unread(I64_MAX, {"error": 1}, []),
            "cross": [_unread(I64_MAX, {}, []), _unread(I64_MIN, {}, [])],
        },
    ),
    (
        "a total past the bottom",
        {
            "drift": _unread(I64_MIN, {"error": 1}, ["a"]),
            "cross": [_unread(I64_MIN, {}, [])],
        },
    ),
    (
        "a cause count past the top in a small total",
        {
            "drift": _unread(1, {"timeout": I64_MAX, "error": I64_MIN}, ["a"]),
            "cross": [_unread(1, {"timeout": I64_MAX, "error": I64_MIN}, ["b"])],
        },
    ),
    # unaccounted: a total of one and over
    (
        "unaccounted zero",
        {"provenance": {"unaccounted_total": 0, "unaccounted": ["p"]}},
    ),
    (
        "unaccounted negative",
        {"provenance": {"unaccounted_total": -1, "unaccounted": ["p"]}},
    ),
    ("unaccounted one, no rows", {"provenance": {"unaccounted_total": 1}}),
    (
        "unaccounted 25, rows twelve",
        {
            "provenance": {"unaccounted_total": 25, "unaccounted": _ids("p", 12)},
        },
    ),
    (
        "unaccounted at the top",
        {"provenance": {"unaccounted_total": I64_MAX, "unaccounted": ["\ud800"]}},
    ),
    # typo scopes: one and over, joined into scope
    ("one rare scope", {"rare_scopes": ["projets:x"]}),
    ("ten rare scopes", {"rare_scopes": _ids("s", 10)}),
    ("twelve rare scopes", {"rare_scopes": _ids("s", 12)}),
    ("rare scopes odd", {"rare_scopes": ["", "a, b", "é\ud800", "", "\U0001f600"]}),
    ("one empty rare scope", {"rare_scopes": [""]}),
]


def _rows() -> list[dict[str, Any]]:
    return [
        {
            "k": "rec",
            "case": name,
            "in": _case_in(c),
            "r": [_rec_out(r) for r in hr._compute_recommendations(_report(c))],
        }
        for name, c in _CASES
    ]


# The sweeps. Every draw below is made in the order the statements read.

_ID_POOL = [*_TEXTS, *_ids("m", 12)]
_CAUSE_POOL = [*_CAUSE_VALUES, "", "zz", "é\ud800", "￿", "\U0001f600"]


def _draw_size(d: _Draw) -> int:
    """By ``pick(2)``: 1 ``pick(6)``, around the floors; 0 `draw_count`."""
    if d.pick(2):
        return d.pick(6)
    return draw_count(d)


def _draw_ids(d: _Draw) -> list[str]:
    """``pick(14)`` ids of `_ID_POOL`, repeats possible."""
    return [_ID_POOL[d.pick(len(_ID_POOL))] for _ in range(d.pick(14))]


def _draw_debt(d: _Draw) -> dict[str, Any]:
    """A debt or a group: the total, the rows, the unread count, ``pick(4)``
    distinct causes of `_CAUSE_POOL` from ``pick(len)`` on, each a
    `_draw_size`, and the ids."""
    total = _draw_size(d)
    rows = _draw_ids(d)
    unread = _draw_size(d)
    n = d.pick(4)
    start = d.pick(len(_CAUSE_POOL))
    causes = {}
    for j in range(n):
        causes[_CAUSE_POOL[(start + j) % len(_CAUSE_POOL)]] = _draw_size(d)
    ids = _draw_ids(d)
    return _unread(unread, causes, ids, total_drifted=total, rows=rows)


def draw_buckets(d: _Draw) -> dict[str, Any]:
    """A case as the rows spell one: the dead weight; the contradicted
    when ``pick(2)``; the cold bucket; the debt, the groups (``pick(4)``)
    and the provenance each when ``pick(2)``; the rare scopes
    (``pick(14)`` of `_TEXTS`) when ``pick(2)``."""
    c: dict[str, Any] = {"dead_weight": _draw_ids(d)}
    c["contradicted"] = _draw_ids(d) if d.pick(2) else []
    min_retrievals = draw_count(d)
    total = _draw_size(d)
    c["cold"] = _cold(total, _draw_ids(d), min_retrievals)
    if d.pick(2):
        c["drift"] = _draw_debt(d)
    if d.pick(2):
        c["cross"] = [_draw_debt(d) for _ in range(d.pick(4))]
    if d.pick(2):
        unaccounted = _draw_size(d)
        c["provenance"] = {
            "unaccounted_total": unaccounted,
            "unaccounted": _draw_ids(d),
        }
    if d.pick(2):
        c["rare_scopes"] = [_TEXTS[d.pick(len(_TEXTS))] for _ in range(d.pick(14))]
    return c


def _line(report: hm.HealthReport) -> str:
    recs = hr._compute_recommendations(report)
    if any(not I64_MIN <= r.count <= I64_MAX for r in recs):
        return "NotPorted"
    return json.dumps([r.to_dict() for r in recs])


def _sweep(kind: str, seed: int, count: int) -> dict[str, Any]:
    d = _Draw(seed)
    lines = []
    for i in range(count):
        report = draw_report(d, i) if kind == "report" else _report(draw_buckets(d))
        lines.append(_line(report))
    return {
        "k": kind,
        "seed": seed,
        "count": count,
        "declined": lines.count("NotPorted"),
        "sha256": hashlib.sha256("\n".join(lines).encode("ascii")).hexdigest(),
    }


def generate() -> dict[str, bytes]:
    rows = _rows()
    header = {
        "fixture": "health_recommend",
        "count": len(rows),
        "caps": {
            "recommendation_row": hm._RECOMMENDATION_ROW_CAP,
            "recommendation_size_floor": hm._RECOMMENDATION_SIZE_FLOOR,
        },
        "kinds": list(hm.RECOMMENDATION_KINDS),
        "remedies": [[k, v] for k, v in hr._UNREAD_REMEDIES.items()],
    }
    sweeps = [
        _sweep("report", REPORT_SEED, REPORT_COUNT),
        _sweep("buckets", BUCKETS_SEED, BUCKETS_COUNT),
    ]
    return {"health_recommend.jsonl": jsonl([header, *rows, *sweeps])}
