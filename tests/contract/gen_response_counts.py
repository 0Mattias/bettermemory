"""Fixtures: the commit-drift stamps of a search's hits
(``response_counts.jsonl``, not gated).

The native build reads it in
``native/crates/bettermemory-core/src/response_counts.rs``. This pins it to
`_response`'s `ResponseBuilder.apply_commit_drift_unread`,
`apply_commit_drift_unchecked`, `attach_commit_drift_counts` and
`_stamp_hit_drift`, and to `_response_commit_counts.count_hits`.

One JSON object per line, keys sorted, ASCII. The first line is the header
``{"k": "header", "count": n, "at_base": ..., "texts": [...]}``. Every
other line is a case: ``f`` names the function, ``a`` its arguments and
``o`` the answer. A ``dict`` whose key order matters (a row, its
``verification``, ``claim_drift``) is written ``{"d": [[key, value],
...]}`` in its order, so the order is pinned; any other value is its JSON
form. A leg is null (does not apply), ``{"u": why}``
(`CommitDriftUnread`), ``{"c": why}`` (`CommitLegUnchecked(why)`) or
``{"r": [count, claims_checked, claims_drifted, basis]}``
(`ResolvedCommitDrift`). A hit is ``{"id", "v" (last_verified_at's
isoformat or null), "a" (its claim-anchored missing paths), "m" (its
missing paths), "p" (its paths present but attested absent)}``.

A row after a call is written as its changes over the row before: a list
of ``[path, value]``, where ``path`` is the list of keys down to the key
set (``["verification", "recommendation"]``) and ``value`` the value it
holds after. Applied in order, each replaces the value of a key the dict
holds, in its place, or appends the key, as a ``dict`` assignment does;
the generator checks that applying them to the row before gives the row
after, keys in their order. A text longer than 60 characters in an answer
(a recommendation) is written ``{"x": i}``, the header's ``texts[i]``.

- ``un``: ``apply_commit_drift_unread(a.row, HistoryUnread(a.why))``;
  ``o`` the row's changes.
- ``uc``: ``apply_commit_drift_unchecked(a.row, CommitLegUnchecked(a.why))``;
  ``o`` ``{"row": the row's changes}``, with ``"raised"`` the class where
  it raises.
- ``st``: ``_stamp_hit_drift(a.row, a.hit, a.leg)``; ``o`` as ``uc``'s.
- ``at``: ``a`` holds the case's changes over the header's ``at_base``;
  with them, ``attach_commit_drift_counts(a.rows, a.hits, a.mems,
  caller_origin=None)`` with `commit_legs.CommitLegs` replaced by a
  scripted double: ``a.active`` its `active`; ``a.roots`` each record
  tag's `read_root`; ``a.legs`` each tag's leg; ``a.fail`` the call that
  raises `RuntimeError` (``"new"``, ``"store"``, ``"read_root:<tag>"`` or
  ``"lookup:<tag>"``) or null; ``a.resume`` the read budget owner's resume
  point ``[root, after]`` or null (no owner). ``a.rows`` are the rows by
  their changes (``verdict``, ``status``, ``trust_unavailable``) over
  ``{"id": "r<i>", "staleness_verdict": "fresh", "verification":
  {"status": "fresh"}}``. ``a.mems`` are the records
  the search loaded, ``{"id", "t": tag}``. ``o`` ``{"out": each row's
  changes, "log": the double's calls}``, with ``"raised"`` where it
  raises. The log holds ``["new"]``, ``["prime", ids]``, ``["read_root",
  tag]``, ``["lookup", tag, stamp]`` and ``["store"]`` in call order.

Nothing here depends on the Python release or the platform: no path, and
no error text (only the class raised).
"""

from __future__ import annotations

import copy
import json
from datetime import datetime
from types import SimpleNamespace
from typing import Any

from bettermemory import commit_legs, git_read_budget
from bettermemory._response import ResponseBuilder, _stamp_hit_drift
from bettermemory.commit_legs import CommitLegUnchecked
from bettermemory.origin_history import HistoryUnread
from bettermemory.verify import ResolvedCommitDrift

from ._common import jsonl

_UNREAD = [m.value for m in HistoryUnread]
_UNCHECKED = ["unmapped_anchor", "unconfirmed", "no_history", "no_home"]
_STAMP = "2026-03-04T05:06:07+00:00"
_EARLY = "2025-01-02T03:04:05+00:00"
_LATE = "2026-07-08T09:10:11+01:00"


def _od(value: Any) -> Any:
    """A value with every dict's order written out."""
    if isinstance(value, dict):
        return {"d": [[k, _od(v)] for k, v in value.items()]}
    if isinstance(value, (list, tuple)):
        return [_od(v) for v in value]
    return value


def _set(enc: dict[str, Any], path: list[str], value: Any) -> None:
    """``enc[path...] = value`` over the pair form, in place."""
    node = enc
    for key in path[:-1]:
        node = next(v for k, v in node["d"] if k == key)
    for pair in node["d"]:
        if pair[0] == path[-1]:
            pair[1] = value
            return
    node["d"].append([path[-1], value])


def _same(a: Any, b: Any) -> bool:
    """Equal as written: ``True`` and ``1`` (or ``0`` and ``0.0``) differ,
    as the row's value does after an assignment."""
    return json.dumps(a) == json.dumps(b)


def _changes(before: Any, after: Any, path: tuple[str, ...] = ()) -> list[Any]:
    """The ``[path, value]`` list that turns the pair form ``before`` into
    ``after``: a key whose value is a dict in both is followed into."""
    out: list[Any] = []
    prior = dict((k, v) for k, v in before["d"])
    for key, value in after["d"]:
        if key in prior and _same(prior[key], value):
            continue
        old = prior.get(key)
        if isinstance(old, dict) and isinstance(value, dict):
            out += _changes(old, value, (*path, key))
            continue
        out.append([[*path, key], value])
    return out


def _delta(before: Any, after: Any) -> list[Any]:
    """`_changes`, checked: applied to ``before`` they give ``after``, keys
    in their order."""
    changes = _changes(before, after)
    rebuilt = copy.deepcopy(before)
    for path, value in changes:
        _set(rebuilt, path, copy.deepcopy(value))
    if not _same(rebuilt, after):
        raise AssertionError(f"the changes do not rebuild the row: {before} {after}")
    return changes


def _texts(value: Any, table: list[str]) -> Any:
    """``value`` with each text longer than 60 characters written
    ``{"x": i}``, ``table[i]`` the text."""
    if isinstance(value, str) and len(value) > 60:
        if value not in table:
            table.append(value)
        return {"x": table.index(value)}
    if isinstance(value, list):
        return [_texts(v, table) for v in value]
    if isinstance(value, dict):
        return {k: _texts(v, table) for k, v in value.items()}
    return value


def _leg(spec: Any) -> Any:
    if spec is None:
        return None
    if "u" in spec:
        return HistoryUnread(spec["u"])
    if "c" in spec:
        return CommitLegUnchecked(spec["c"])
    count, checked, drifted, basis = spec["r"]
    return ResolvedCommitDrift(
        count=count, claims_checked=checked, claims_drifted=tuple(drifted), basis=basis
    )


def _hit(spec: dict[str, Any]) -> Any:
    stamp = spec.get("v")
    return SimpleNamespace(
        id=spec["id"],
        last_verified_at=None if stamp is None else datetime.fromisoformat(stamp),
        path_drift_claim_anchored_missing_paths=list(spec.get("a", [])),
        path_drift_missing_paths=list(spec.get("m", [])),
        path_drift_present_but_attested_absent=list(spec.get("p", [])),
    )


def _row(verdict: Any = "fresh", status: Any = "fresh", **extra: Any) -> dict[str, Any]:
    row: dict[str, Any] = {"id": "m1", "staleness_verdict": verdict}
    row["verification"] = {"status": status, "recommendation": "Earlier."}
    row.update(extra)
    return row


def _mutated(fn: Any, row: dict[str, Any]) -> dict[str, Any]:
    before = _od(row)
    out: dict[str, Any] = {}
    try:
        fn(row)
    except Exception as exc:  # noqa: BLE001 - the class is the answer
        out["raised"] = type(exc).__name__
    out["row"] = _delta(before, _od(row))
    return out


def _appliers() -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []
    guards: list[dict[str, Any]] = [
        _row(),
        _row(status="never"),
        _row(status="stale", verdict="spot_check_required"),
        _row(status="remote", verdict="spot_check_required"),
        _row(trust_unavailable=True),
        _row(trust_unavailable=1),
        _row(trust_unavailable="yes"),
        _row(trust_unavailable=False),
        _row(trust_unavailable=0),
        _row(trust_unavailable=""),
        _row(trust_unavailable=None),
        _row(trust_unavailable=[]),
        _row(trust_unavailable=0.0),
        {"id": "m1", "staleness_verdict": "fresh"},
        {"id": "m1", "staleness_verdict": "fresh", "verification": "fresh"},
        {"id": "m1", "staleness_verdict": "fresh", "verification": None},
        {"id": "m1", "staleness_verdict": "fresh", "verification": ["remote"]},
        {"id": "m1", "staleness_verdict": "fresh", "verification": {}},
        {"id": "m1", "staleness_verdict": "fresh", "verification": {"status": None}},
        {
            "id": "m1",
            "staleness_verdict": "fresh",
            "verification": {"status": ["remote"]},
        },
        {
            "id": "m1",
            "staleness_verdict": "fresh",
            "verification": {"status": "REMOTE"},
        },
        {
            "commit_drift_unread": False,
            "commit_drift_unchecked": False,
            "id": "m1",
            "staleness_verdict": "fresh",
            "verification": {"recommendation": None, "status": "fresh"},
        },
    ]
    unread = [(w, guards[0]) for w in _UNREAD[1:]]
    unread += [(_UNREAD[0], g) for g in guards]
    for why, row in unread:
        row = copy.deepcopy(row)
        arg = _od(row)
        got = _mutated(
            lambda r, w=why: ResponseBuilder.apply_commit_drift_unread(
                r, HistoryUnread(w)
            ),
            row,
        )
        cases.append({"f": "un", "a": {"row": arg, "why": why}, "o": got["row"]})
    verdicts: list[Any] = [
        "fresh",
        "spot_check_recommended",
        "spot_check_required",
        "Fresh",
        "",
        5,
        None,
        ["fresh"],
    ]
    unchecked = [(w, guards[0]) for w in [*_UNCHECKED[1:], "other"]]
    unchecked += [(_UNCHECKED[0], g) for g in guards]
    unchecked += [("other", g) for g in guards[3:6]]
    for why, row in unchecked:
        row = copy.deepcopy(row)
        arg = _od(row)
        got = _mutated(
            lambda r, w=why: ResponseBuilder.apply_commit_drift_unchecked(
                r, CommitLegUnchecked(w)
            ),
            row,
        )
        cases.append({"f": "uc", "a": {"row": arg, "why": why}, "o": got})
    # Every verdict under a status whose recommendation is replaced; the
    # three verdict words under a remote stamp, whose recommendation stays.
    pairs = [(v, "fresh") for v in verdicts] + [(v, "remote") for v in verdicts[:3]]
    for verdict, status in pairs:
        row = _row(verdict=verdict, status=status)
        arg = _od(row)
        got = _mutated(
            lambda r: ResponseBuilder.apply_commit_drift_unchecked(
                r, CommitLegUnchecked("no_home")
            ),
            row,
        )
        cases.append({"f": "uc", "a": {"row": arg, "why": "no_home"}, "o": got})
    for why in ["no_home", "other"]:
        row = {"id": "m1", "verification": {"status": "fresh"}}
        arg = _od(row)
        got = _mutated(
            lambda r, w=why: ResponseBuilder.apply_commit_drift_unchecked(
                r, CommitLegUnchecked(w)
            ),
            row,
        )
        cases.append({"f": "uc", "a": {"row": arg, "why": why}, "o": got})
    return cases


# `_stamp_hit_drift` reads a hit's lists, never its stamp, so these carry
# none.
_HITS: list[dict[str, Any]] = [
    {"id": "m1"},
    {"id": "m1", "a": ["a.py"]},
    {"id": "m1", "m": ["a.py", "b.py"]},
    {"id": "m1", "p": ["gone.txt"]},
    {"id": "m1", "a": ["a.py"], "m": ["a.py"], "p": ["x"]},
]


def _stamps() -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []
    legs: list[Any] = [
        {"r": [0, 0, [], "author-date"]},
        {"r": [3, 0, [], "reachability"]},
        {"r": [-1, 0, [], "author-date"]},
        {"r": [0, 0, [], "reachability"]},
        {"r": [1, 2, ["c1"], "author-date"]},
        {"r": [0, 2, [], "reachability"]},
        {"r": [2, -1, ["c2", "c1"], "reachability"]},
        {"r": [2**62, 1, ["cé"], "author-date"]},
        {"u": "timeout"},
        {"u": "call_budget"},
        {"c": "unconfirmed"},
        {"c": "unmapped_anchor"},
        {"c": "other"},
    ]
    statuses = ["fresh", "never", "remote"]
    # Every status against every hit for a moved count; for a count of
    # zero and a negative one, every hit under one status and every status
    # under the hit that holds every list; every leg against one status and
    # the hit whose claim-anchored subset differs from the dict's
    # path_drift block (the recompute reads the hit).
    product = [(legs[1], st, h) for st in statuses for h in _HITS]
    for lg in (legs[0], legs[2]):
        product += [(lg, "fresh", h) for h in _HITS]
        product += [(lg, st, _HITS[4]) for st in statuses[1:]]
    product += [(lg, "stale", _HITS[2]) for lg in legs[3:]]
    product += [(legs[1], st, _HITS[0]) for st in ["stale", "unknown", ""]]
    for leg, status, hit in product:
        row = {"staleness_verdict": "fresh", "verification": {"status": status}}
        row["path_drift"] = {"missing": 1}
        arg = _od(row)
        got = _mutated(
            lambda r, h=hit, lg=leg: _stamp_hit_drift(r, _hit(h), _leg(lg)),
            row,
        )
        cases.append({"f": "st", "a": {"row": arg, "hit": hit, "leg": leg}, "o": got})
    hostile: list[dict[str, Any]] = [
        {"id": "m1", "staleness_verdict": "fresh"},
        {"id": "m1", "staleness_verdict": "fresh", "verification": "fresh"},
        {"id": "m1", "staleness_verdict": "fresh", "verification": None},
        {"id": "m1", "staleness_verdict": "fresh", "verification": [1]},
        {"id": "m1", "staleness_verdict": "fresh", "verification": {}},
        {"id": "m1", "verification": {"status": None}},
        {"id": "m1", "verification": {"status": 7}},
        {"id": "m1", "verification": {"status": ["never"]}},
        {"id": "m1", "verification": {"status": {"never": 1}}},
        {
            "claim_drift": None,
            "commit_drift_basis": None,
            "commit_drift_count": None,
            "id": "m1",
            "verification": {"status": "never"},
        },
    ]
    # An unhashable status raises only where the ladder asks the raise
    # statuses: a moved count, or a claim-anchored or attested miss.
    moved = {"r": [2, 1, ["c"], "reachability"]}
    still = {"r": [0, 0, [], "author-date"]}
    rough = [(row, moved, _HITS[0]) for row in hostile]
    rough += [(row, still, h) for row in hostile[5:9] for h in (_HITS[0], _HITS[1])]
    rough += [(hostile[7], still, _HITS[3]), (hostile[7], still, _HITS[2])]
    for row, leg, hit in rough:
        row = copy.deepcopy(row)
        arg = _od(row)
        got = _mutated(
            lambda r, h=hit, lg=leg: _stamp_hit_drift(r, _hit(h), _leg(lg)),
            row,
        )
        cases.append({"f": "st", "a": {"row": arg, "hit": hit, "leg": leg}, "o": got})
    return cases


class _Fail(RuntimeError):
    pass


def _attach(a: dict[str, Any]) -> dict[str, Any]:
    log: list[Any] = []
    fail = a.get("fail")

    def check(call: str) -> None:
        if call == fail:
            raise _Fail(call)

    class Double:
        def __init__(self, caller_origin: Any, admission: Any, anchoring: Any) -> None:
            log.append(["new"])
            check("new")
            self.active = a["active"]

        def prime(self, ids: Any) -> None:
            log.append(["prime", list(ids)])

        def read_root(self, record: Any) -> Any:
            log.append(["read_root", record.t])
            check(f"read_root:{record.t}")
            return a["roots"].get(record.t)

        def lookup(self, record: Any, stamp: Any, *, resolve: bool = True) -> Any:
            log.append(["lookup", record.t, stamp.isoformat()])
            check(f"lookup:{record.t}")
            return True, _leg(a["legs"].get(record.t))

        def store(self) -> None:
            log.append(["store"])
            check("store")

    rows = []
    for i, spec in enumerate(a["rows"]):
        row: dict[str, Any] = {"id": f"r{i}"}
        row["staleness_verdict"] = spec.get("verdict", "fresh")
        row["verification"] = {"status": spec.get("status", "fresh")}
        if "trust_unavailable" in spec:
            row["trust_unavailable"] = spec["trust_unavailable"]
        rows.append(row)
    before = [_od(r) for r in rows]
    hits = [_hit(h) for h in a["hits"]]
    mems = [SimpleNamespace(id=m["id"], t=m["t"]) for m in a["mems"]]
    real = commit_legs.CommitLegs
    owner = None
    if a.get("resume") is not None:
        root, after = a["resume"]
        owner = git_read_budget.ReadBudget(resume=(root, after))
    token = git_read_budget._OWNER.set(owner)
    commit_legs.CommitLegs = Double  # type: ignore[misc,assignment]
    out: dict[str, Any] = {}
    # The double reads no origin.
    caller_origin: Any = None
    try:
        ResponseBuilder(stale_after_days=30).attach_commit_drift_counts(
            rows, hits, mems, caller_origin=caller_origin
        )
    except _Fail:
        out["raised"] = "RuntimeError"
    except Exception as exc:  # noqa: BLE001 - the class is the answer
        out["raised"] = type(exc).__name__
    finally:
        commit_legs.CommitLegs = real  # type: ignore[misc]
        git_read_budget._OWNER.reset(token)
    out["out"] = [_delta(b, _od(r)) for b, r in zip(before, rows, strict=True)]
    out["log"] = log
    return out


def _h(i: int, stamp: str | None = _STAMP, **extra: Any) -> dict[str, Any]:
    return {"id": f"m{i}", "v": stamp, **extra}


def _m(i: int, tag: str | None = None) -> dict[str, Any]:
    return {"id": f"m{i}", "t": tag or f"t{i}"}


_RES = {"r": [2, 1, ["c1"], "reachability"]}
_ZERO = {"r": [0, 0, [], "author-date"]}


def _attach_base() -> dict[str, Any]:
    four = [_h(1), _h(2), _h(3), _h(4)]
    mems4 = [_m(1), _m(2), _m(3), _m(4)]
    legs4 = {"t1": _RES, "t2": {"u": "shallow"}, "t3": {"c": "no_history"}, "t4": None}
    roots4 = {"t1": "/r/a", "t2": "/r/b", "t3": "/r/a", "t4": "/r/c"}
    base = {
        "rows": [{}, {}, {}, {}],
        "hits": four,
        "mems": mems4,
        "legs": legs4,
        "roots": roots4,
        "active": True,
        "fail": None,
        "resume": None,
    }
    return base


def _attach_args() -> list[dict[str, Any]]:
    """Each case's changes over `_attach_base`."""
    out: list[dict[str, Any]] = []

    def case(**changes: Any) -> None:
        out.append(copy.deepcopy(changes))

    case()
    case(active=False)
    case(hits=[], rows=[], mems=[])
    case(hits=[_h(1, None), _h(2), _h(3, None), _h(4)])
    case(mems=[_m(2), _m(4)])
    case(mems=[_m(1, "a"), _m(2), _m(1, "b")], legs={"a": None, "b": _RES, "t2": _ZERO})
    case(hits=[_h(1), _h(1), _h(2)], rows=[{}, {}, {}])
    case(rows=[{}, {}])
    case(rows=[{}, {}, {}, {}, {}])
    case(legs={"t1": None, "t2": None, "t3": None, "t4": None})
    case(rows=[{"trust_unavailable": True}, {"status": "remote"}, {}, {}])
    case(
        rows=[{"verdict": "spot_check_required", "status": "never"}, {}, {}, {}],
        hits=[_h(1, a=["a.py"]), _h(2), _h(3), _h(4)],
    )
    for resume in [
        ["/r/a", False],
        ["/r/a", True],
        ["/r/b", False],
        ["/r/b", True],
        ["/r/c", True],
        ["/r/z", False],
    ]:
        case(resume=resume)
    case(resume=["/r/a", True], hits=[_h(1), _h(2, None), _h(3), _h(4)])
    case(resume=["/r/x", False], roots={"t1": None, "t2": "/r/x", "t3": None})
    case(resume=["/r/a", True], active=False)
    for fail in ["new", "store", "read_root:t2", "lookup:t1", "lookup:t3"]:
        case(fail=fail)
    for fail in ["read_root:t2", "lookup:t3"]:
        case(fail=fail, resume=["/r/b", False])
    case(rows=[{}, {"verdict": None}, {}, {}], legs={"t2": {"c": "other"}})
    # Each hit's own stamp reaches its lookup, in the rotated order too.
    stamped = [_h(1, _EARLY), _h(2), _h(3, _LATE), _h(4, _EARLY)]
    case(hits=stamped)
    case(hits=stamped, resume=["/r/b", False])
    return out


def _cases() -> list[dict[str, Any]]:
    cases = [*_appliers(), *_stamps()]
    for changes in _attach_args():
        a = {**_attach_base(), **copy.deepcopy(changes)}
        cases.append({"f": "at", "a": changes, "o": _attach(a)})
    return cases


def generate() -> dict[str, bytes]:
    """``response_counts.jsonl``: not gated."""
    table: list[str] = []
    cases = [{**c, "o": _texts(c["o"], table)} for c in _cases()]
    header = {
        "k": "header",
        "count": len(cases),
        "at_base": _attach_base(),
        "texts": table,
    }
    return {"response_counts.jsonl": jsonl([header, *cases])}
