"""Fixtures: `memory_search`'s top-hit expansion
(``handler_search_expand.jsonl``, not gated; ``handler_search_expand_posix.jsonl``,
POSIX only).

The native build reads them in
``native/crates/bettermemory-core/src/handlers/search_request/expand.rs``.
This pins `handlers.search`'s `_expand_top_hit`, `_apply_expanded_drift`
and `_expand_unread`.

One JSON object per line, keys sorted, ASCII. The first line is the header
``{"k": "header", "count": n, "texts": [...]}``. A ``dict`` whose key
order matters (a row, its ``verification``, ``path_drift``,
``commit_drift``) is written ``{"d": [[key, value], ...]}`` in its order;
any other value is its JSON form. A text longer than 60 characters (a
recommendation) is written ``{"x": i}``, the header's ``texts[i]``. A
float that is not finite, or that 15 significant digits do not spell
exactly (JSON has no NaN, and a reader may round a longer one), is
written ``{"float": repr(value)}``.

Every case runs `_expand_top_hit(deps, a.out, hits, a.et, ...)`: ``a.out``
the response rows, ``a.ids`` the ids of ``hits`` (``hits[0].id`` is read),
``a.et`` `expand_top`; ``deps.store.load_one`` answers ``a.load``: a
record, or ``{"raise": class}`` (`MemoryNotFoundError`, `TombstonedError`,
an OSError or a sqlite3.Error, which the reference catches, or another
class, which it does not). ``o`` is ``{"out": the rows after, "te":
[expanded_id, drift_missing, commit_drift_status, commits_since_verify]}``,
or ``{"out": ..., "raise": class}`` where the call raises.

``handler_search_expand.jsonl``: `memory_verdict` is replaced by a script
(``a.v``) building the `MemoryVerdict`: ``rec`` the verification's
recommendation, ``pd`` the `PathDriftReport`'s non-empty fields, ``cd``
null or ``[status, commits_since_verify, recommendation, claims_checked,
claims_drifted, basis]``, ``sv`` the verdict, ``u`` the unread why or null,
``c`` the unchecked why or null; or ``{"raise": class}``. The loaded record
is ``{"id", "body"}``. No path, no git, no error text.

``handler_search_expand_posix.jsonl``: the real `memory_verdict` over the
real `commit_legs.CommitLegs`, with `commit_legs._DriftPass`, the
admission and the anchoring replaced by the scripted ones of
`gen_commit_legs` (``passes``, ``adm``, ``anc``, ``caller`` as that
generator spells them; ``unstamped`` drops the record's stamp), and
`verdict.path_drift_or_failed` by a script
answering ``pd``. The loaded record is a record of `gen_commit_legs`
(``rec``) with ``id``, its stamp ``SINCE``. ``o.log`` holds every call the
scripted pass, admission and anchoring saw, and ``["pd", body, root,
anchor rule]`` per path drift read. `now` is ``NOW`` and the stale days
``STALE_DAYS``. POSIX only,
as `commit_legs_posix`: a pass is opened at ``str(Path(cwd))``.

The claims read again with the hit (`claims_gone_false`) are the Python
build's alone: both files answer that none is false, and leave out the key.
"""

from __future__ import annotations

import datetime as dt
import itertools
import math
import os
import sqlite3
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import commit_legs as cl
from bettermemory import verdict as verdict_mod
from bettermemory._response import ResponseBuilder
from bettermemory.commit_legs import CommitLegUnchecked
from bettermemory.handlers import search as hs
from bettermemory.origin_history import HistoryUnread
from bettermemory.search import EXPAND_TOP_SCORE_MARGIN
from bettermemory.store import MemoryNotFoundError, TombstonedError
from bettermemory.verdict import MemoryVerdict
from bettermemory.verify import CommitDriftStatus
from bettermemory.verify_anchoring import PathDriftReport
from bettermemory.verify_basis import unread_recommendation
from bettermemory.verify_status import VerificationStatus

from ._common import jsonl
from .gen_commit_legs import (
    HOME,
    SINCE,
    _Counting,
    _pass_class,
    _record,
    _ScriptedAnchoring,
    _World,
)

NOW = dt.datetime(2026, 1, 9, 3, 4, 5, tzinfo=dt.timezone.utc)
STALE_DAYS = 30
TOP = "01JAAAAAAAAAAAAAAAAAAAAAAA"
NEXT = "01JBBBBBBBBBBBBBBBBBBBBBBB"
CLAIM = "symbol:src/a.py::f"

_RAISES: dict[str, type[BaseException]] = {
    "MemoryNotFoundError": MemoryNotFoundError,
    "TombstonedError": TombstonedError,
    "OSError": OSError,
    "FileNotFoundError": FileNotFoundError,
    "PermissionError": PermissionError,
    "OperationalError": sqlite3.OperationalError,
    "DatabaseError": sqlite3.DatabaseError,
    "ValueError": ValueError,
    "RuntimeError": RuntimeError,
    "TypeError": TypeError,
}

_PD_FIELDS = (
    "checked",
    "missing",
    "verified",
    "expected_absent",
    "dropped_as_route",
    "claim_anchored_missing",
    "unconfirmed",
    "unconfirmed_reasons",
    "present_but_attested_absent",
)


def _od(value: Any, texts: list[str]) -> Any:
    """A value with every dict's order written out and each long text an
    index into `texts`."""
    if isinstance(value, dict):
        return {"d": [[k, _od(v, texts)] for k, v in value.items()]}
    if isinstance(value, (list, tuple)):
        return [_od(v, texts) for v in value]
    if _big(value):
        return {"int": str(value)}
    if _odd_float(value):
        return {"float": repr(value)}
    if isinstance(value, str) and len(value) > 60:
        if value not in texts:
            texts.append(value)
        return {"x": texts.index(value)}
    return value


def _plain(top: dict[str, Any], texts: list[str]) -> dict[str, Any]:
    """`top` with its rows (``out``) in the ordered form and every other
    value plain, each long text an index into `texts`."""
    return {
        k: _od(v, texts) if k == "out" else _texts(v, texts) for k, v in top.items()
    }


def _big(value: Any) -> bool:
    """An int JSON readers would round: more than 15 digits."""
    return (
        isinstance(value, int)
        and not isinstance(value, bool)
        and len(str(abs(value))) > 15
    )


def _odd_float(value: Any) -> bool:
    """A float JSON cannot spell (NaN, an infinity) or a reader may round
    (more than 15 significant digits)."""
    return isinstance(value, float) and (
        not math.isfinite(value) or float(f"{value:.15g}") != value
    )


def _texts(value: Any, texts: list[str]) -> Any:
    if isinstance(value, dict):
        return {k: _texts(v, texts) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [_texts(v, texts) for v in value]
    return _od(value, texts) if isinstance(value, str) or _big(value) else value


def _report(pd: dict[str, Any] | None) -> PathDriftReport:
    pd = pd or {}
    fields: dict[str, Any] = {k: tuple(pd.get(k, ())) for k in _PD_FIELDS}
    return PathDriftReport(**fields, anchor=pd.get("anchor"))


def _scripted_verdict(v: dict[str, Any]) -> MemoryVerdict:
    cd = v.get("cd")
    commit = (
        None
        if cd is None
        else CommitDriftStatus(
            status=cd[0],
            commits_since_verify=cd[1],
            recommendation=cd[2],
            claims_checked=cd[3],
            claims_drifted=tuple(cd[4]),
            basis=cd[5],
        )
    )
    return MemoryVerdict(
        id=TOP,
        verification=VerificationStatus(
            status="fresh",
            last_verified_at=None,
            age_days=None,
            recommendation=v.get("rec"),
            stale_after_days=STALE_DAYS,
        ),
        path_drift=_report(v.get("pd")),
        commit_drift=commit,
        staleness_verdict=v.get("sv", "fresh"),
        commit_drift_unread=None if v.get("u") is None else HistoryUnread(v["u"]),
        commit_drift_unchecked=None
        if v.get("c") is None
        else CommitLegUnchecked(v["c"]),
    )


class _Store:
    def __init__(self, load: dict[str, Any], record: Any) -> None:
        self.load = load
        self.record = record

    def load_one(self, memory_id: str) -> Any:
        if "raise" in self.load:
            raise _RAISES[self.load["raise"]](memory_id)
        return self.record


def _deps(store: Any) -> Any:
    return SimpleNamespace(
        store=store,
        config=SimpleNamespace(
            behavior=SimpleNamespace(verification_stale_days=STALE_DAYS)
        ),
        responses=ResponseBuilder,
    )


def _run(
    case: dict[str, Any], deps: Any, origin: Any, anchoring: Any, links: Any
) -> Any:
    out = [dict(r) for r in case["out"]]
    # Deep enough for the nested dicts the expansion changes in place.
    for r in out:
        if isinstance(r.get("verification"), dict):
            r["verification"] = dict(r["verification"])
    hits: Any = [SimpleNamespace(id=i) for i in case["ids"]]
    try:
        with mock.patch.object(hs, "claims_gone_false", lambda *_a, **_kw: {}):
            te = hs._expand_top_hit(
                deps,
                out,
                hits,
                case["et"],
                current_origin=origin,
                now=NOW,
                anchoring=anchoring,
                links=links,
            )
    except Exception as exc:  # noqa: BLE001 - the class is the answer
        answer: dict[str, Any] = {"raise": type(exc).__name__}
    else:
        answer = {"te": list(te)}
    for row in out:
        row.pop("_claims_false", None)
    return {"out": out, **answer}


def _scripted_case(case: dict[str, Any], texts: list[str]) -> dict[str, Any]:
    record = SimpleNamespace(id=TOP, body=case.get("body", "the body"))
    deps = _deps(_Store(case.get("load", {}), record))
    v = case.get("v", {})

    def scripted(memory: Any, **_kw: Any) -> MemoryVerdict:
        if "raise" in v:
            raise _RAISES[v["raise"]]("scripted")
        return _scripted_verdict(v)

    with mock.patch.object(hs, "memory_verdict", scripted):
        o = _run(case, deps, None, None, None)
    a = {k: case[k] for k in ("out", "ids", "et")}
    a["load"] = case.get("load", {"id": TOP, "body": record.body})
    a["v"] = v
    return {"n": case["n"], "a": _plain(a, texts), "o": _plain(o, texts)}


def _legs_case(case: dict[str, Any], texts: list[str]) -> dict[str, Any]:
    world = _World(case)
    admission = None if case["adm"] is None else _Counting(case["adm"], world.log)
    anchoring: Any = (
        None if case["anc"] is None else _ScriptedAnchoring(case["anc"], world.log)
    )
    caller = case["caller"]
    origin: Any = None if caller is None else SimpleNamespace(**caller)
    record = _record(TOP, case["rec"])
    record.last_verified_at = None if case["unstamped"] else SINCE
    deps = _deps(_Store(case.get("load", {}), record))

    def detect(body: str, **kw: Any) -> PathDriftReport:
        anchor = kw["anchor"]
        world.log.append(
            ["pd", body, kw["worktree_root"], None if anchor is None else anchor.rule]
        )
        return _report(case.get("pd"))

    env = dict(os.environ)
    env["HOME"] = HOME
    with (
        mock.patch.dict(os.environ, env, clear=True),
        mock.patch.object(cl, "_DriftPass", _pass_class(world, admission)),
        mock.patch.object(verdict_mod, "path_drift_or_failed", detect),
    ):
        o = _run(case, deps, origin, anchoring, admission)
    o["log"] = world.log
    a = {
        k: case[k]
        for k in (
            "out",
            "ids",
            "et",
            "caller",
            "adm",
            "anc",
            "passes",
            "rec",
            "unstamped",
        )
    }
    a["pd"] = case.get("pd")
    a["load"] = case.get("load", {"id": TOP})
    return {"n": case["n"], "a": _plain(a, texts), "o": _plain(o, texts)}


def _verification(status: str = "fresh", rec: Any = None) -> dict[str, Any]:
    return {"status": status, "recommendation": rec}


def _row(rid: Any = TOP, **kw: Any) -> dict[str, Any]:
    row: dict[str, Any] = {
        "id": rid,
        "relevance": "high",
        "score": 0.5,
        "staleness_verdict": "fresh",
        "verification": _verification(),
        "path_drift_checked": 0,
        "path_drift_missing": 0,
    }
    for k, v in kw.items():
        if v is _DROP:
            row.pop(k, None)
        else:
            row[k] = v
    return row


_DROP = object()


def _pair(top: dict[str, Any], nxt: dict[str, Any]) -> list[dict[str, Any]]:
    return [_row(**top), _row(NEXT, **nxt)]


def _c(n: str, out: list[dict[str, Any]], **kw: Any) -> dict[str, Any]:
    return {
        "n": n,
        "out": out,
        "ids": kw.pop("ids", [r.get("id") for r in out]),
        "et": kw.pop("et", True),
        **kw,
    }


_UNREAD_TEXT = unread_recommendation(HistoryUnread.TIMEOUT)
_UNCHECKED_TEXT = cl.unchecked_recommendation(CommitLegUnchecked("no_home"))
_DRIFTED = {
    "commit_drift": {"status": "drift", "commits_since_verify": 2},
    "commit_drift_count": 2,
    "commit_drift_basis": "author-date",
    "claim_drift": {"checked": 1, "drifted": [CLAIM]},
}
_PD = {"checked": ["src/a.py", "src/b.py"], "missing": ["src/b.py"]}
_CD = ["drift", 3, "three commits", 2, [CLAIM], "reachability"]


def _below() -> tuple[int, int]:
    """An int second hit past 2**53 and an int top one below the float the
    margin scales it to, where that int rounds to the float itself: an
    exact compare says no, a compare through `float` says yes."""
    for n in itertools.count(2**53):
        scaled = n * (1.0 + EXPAND_TOP_SCORE_MARGIN)
        top = int(scaled) - 1
        if scaled.is_integer() and float(top) == scaled:
            return top, n
    raise AssertionError("unreachable")


_BELOW = _below()


_AT_61 = 61 * (1.0 + EXPAND_TOP_SCORE_MARGIN)


def _mixed_score_cases() -> list[dict[str, Any]]:
    """The margin arm over a float beside an int or a bool, zero and NaN:
    `next_score <= 0.0` is False for a NaN second hit, and every compare
    with the NaN it scales to is False, so a NaN second hit never fires."""
    nan = float("nan")
    pairs: list[tuple[str, Any, Any]] = [
        ("a NaN second hit", 1.0, nan),
        ("an int top over a NaN second hit", 1, nan),
        ("a bool top over a NaN second hit", True, nan),
        ("a NaN top over a second hit at zero", nan, 0),
        ("an infinite top over a NaN second hit", float("inf"), nan),
        ("a float top at zero over an int second hit at zero", 0.0, 0),
        ("an int top at zero over an int second hit at zero", 0, 0),
        ("an int top over a negative float second hit", 1, -0.5),
        ("a float top at the margin over an int second hit", _AT_61, 61),
        (
            "a float top a hair under the margin over an int second hit",
            math.nextafter(_AT_61, 0.0),
            61,
        ),
        ("an int top over an infinite second hit", 10**400, float("inf")),
    ]
    return [
        _c(
            f"margin arm, {n}",
            _pair({"relevance": "low", "score": top}, {"score": nxt}),
            v={},
        )
        for n, top, nxt in pairs
    ]


def _scripted_cases() -> list[dict[str, Any]]:
    low = {"relevance": "low"}
    return [
        _c("expand_top off", [_row()], et=False),
        _c("no rows", [], ids=[]),
        _c(
            "label arm, sole hit",
            [_row()],
            v={"pd": _PD, "sv": "spot_check_recommended"},
        ),
        _c(
            "label arm, a second hit ahead", _pair({"score": 0.1}, {"score": 0.9}), v={}
        ),
        _c(
            "margin arm",
            _pair({"relevance": "low", "score": 1.0}, {"score": 0.5}),
            v={},
        ),
        _c(
            "margin arm, short of the margin",
            _pair({"relevance": "low", "score": 1.0}, {"score": 0.99}),
            v={},
        ),
        _c(
            "margin arm, at the margin",
            _pair({"relevance": "low", "score": 63.0}, {"score": 61.0}),
            v={},
        ),
        _c(
            "margin arm, second hit at zero",
            _pair({"relevance": "low", "score": 0.2}, {"score": 0.0}),
            v={},
        ),
        _c(
            "margin arm, both at zero",
            _pair({"relevance": "low", "score": 0.0}, {"score": 0.0}),
            v={},
        ),
        _c(
            "margin arm, negative second hit",
            _pair({"relevance": "low", "score": -1.0}, {"score": -2.0}),
            v={},
        ),
        _c(
            "margin arm, integer scores",
            _pair({"relevance": "low", "score": 3}, {"score": 1}),
            v={},
        ),
        _c(
            "margin arm, bool scores",
            _pair({"relevance": "low", "score": True}, {"score": False}),
            v={},
        ),
        _c(
            "margin arm, an int second hit past the float range",
            _pair({"relevance": "low", "score": 1.0}, {"score": 10**400}),
            v={},
        ),
        _c(
            "margin arm, a text top over an overflowing second hit",
            _pair({"relevance": "low", "score": "x"}, {"score": 10**400}),
            v={},
        ),
        _c(
            "margin arm, a text top over a second hit at zero",
            _pair({"relevance": "low", "score": "x"}, {"score": 0}),
            v={},
        ),
        _c(
            "margin arm, an int top one below the scaled second hit",
            _pair({"relevance": "low", "score": _BELOW[0]}, {"score": _BELOW[1]}),
            v={},
        ),
        _c(
            "margin arm, an int top at the scaled second hit",
            _pair({"relevance": "low", "score": _BELOW[0] + 1}, {"score": _BELOW[1]}),
            v={},
        ),
        *_mixed_score_cases(),
        _c("sole hit, low relevance", [_row(**low)], v={}),
        _c("relevance a non-text", [_row(relevance=None)], v={}),
        _c("relevance missing", [_row(relevance=_DROP)], v={}),
        _c(
            "score missing on top",
            _pair({"relevance": "low", "score": _DROP}, {}),
            v={},
        ),
        _c(
            "score missing on second hit",
            _pair({"relevance": "low"}, {"score": _DROP}),
            v={},
        ),
        _c("score a text", _pair({"relevance": "low", "score": "1.0"}, {}), v={}),
        _c(
            "score None on second hit",
            _pair({"relevance": "low"}, {"score": None}),
            v={},
        ),
        _c("no hits", [_row()], ids=[], v={}),
        *[
            _c(f"load raises {cls}", [_row()], load={"raise": cls}, v={})
            for cls in _RAISES
        ],
        _c("verdict raises", [_row()], v={"raise": "TypeError"}),
        _c(
            "drift reported over a prior block",
            [_row(path_drift={"checked": ["x"]}, **_DRIFTED)],
            v={"pd": {"verified": ["src/v.py"]}, "sv": "fresh"},
        ),
        _c(
            "no drift reported, prior block dropped",
            [
                _row(
                    path_drift={"checked": ["x"]},
                    path_drift_checked=4,
                    path_drift_missing=1,
                )
            ],
            v={"pd": {"checked": ["src/a.py"]}},
        ),
        _c(
            "expected absent reported",
            [_row()],
            v={"pd": {"expected_absent": ["gone.py"]}},
        ),
        _c(
            "attested absent alone",
            [_row()],
            v={"pd": {"present_but_attested_absent": ["p.py"]}},
        ),
        _c(
            "anchored report",
            [_row()],
            v={
                "pd": {
                    "anchor": "home_checkout",
                    "unconfirmed": ["u.py"],
                    "unconfirmed_reasons": ["no view"],
                    "claim_anchored_missing": ["src/b.py"],
                    "missing": ["src/b.py"],
                },
                "sv": "spot_check_required",
            },
        ),
        _c(
            "anchored report with unequal lists",
            [_row()],
            v={
                "pd": {
                    "anchor": "home_checkout",
                    "unconfirmed": ["u.py"],
                    "missing": ["m"],
                }
            },
        ),
        _c(
            "counted with claims",
            [_row(**_DRIFTED)],
            v={"cd": _CD, "sv": "spot_check_recommended"},
        ),
        _c(
            "counted clean",
            [_row()],
            v={"cd": ["clean", 0, None, 0, [], "author-date"]},
        ),
        _c(
            "counted, no claim block",
            [_row(**_DRIFTED)],
            v={
                "cd": ["drift", 1, "one", 0, [], "author-date"],
                "sv": "spot_check_recommended",
            },
        ),
        _c(
            "unread over a count",
            [_row(**_DRIFTED)],
            v={"u": "timeout", "sv": "spot_check_required"},
        ),
        _c(
            "unread, remote",
            [_row(verification=_verification("remote", "r"))],
            v={"u": "shallow"},
        ),
        _c(
            "unread, trust unavailable",
            [_row(trust_unavailable=True)],
            v={"u": "error"},
        ),
        _c(
            "unread, flag held before",
            [_row(commit_drift_unread=True)],
            v={"u": "over_budget"},
        ),
        _c(
            "unchecked over a count",
            [_row(**_DRIFTED)],
            v={"c": "no_home", "sv": "spot_check_recommended"},
        ),
        _c(
            "unchecked, verdict missing",
            [_row(staleness_verdict=_DROP)],
            v={"c": "no_home"},
        ),
        _c("unchecked, an unknown why", [_row()], v={"c": "bogus"}),
        _c(
            "unchecked, remote",
            [_row(verification=_verification("remote", "r"))],
            v={"c": "unconfirmed"},
        ),
        _c(
            "earlier unread, no leg now",
            [
                _row(
                    commit_drift_unread=True,
                    verification=_verification(rec=_UNREAD_TEXT),
                )
            ],
            v={"rec": None},
        ),
        _c(
            "earlier unchecked, no leg now",
            [
                _row(
                    commit_drift_unchecked=True,
                    verification=_verification("stale", _UNCHECKED_TEXT),
                )
            ],
            v={"rec": "re-check it"},
        ),
        _c(
            "earlier unread, recommendation its own",
            [_row(commit_drift_unread=True, verification=_verification(rec="mine"))],
            v={"rec": None},
        ),
        _c(
            "earlier unread flag false",
            [
                _row(
                    commit_drift_unread=False,
                    verification=_verification(rec=_UNREAD_TEXT),
                )
            ],
            v={"rec": None},
        ),
        _c(
            "earlier unread, recommendation unhashable",
            [_row(commit_drift_unread=1, verification=_verification(rec=["x"]))],
            v={},
        ),
        _c(
            "earlier unchecked, recommendation a dict",
            [
                _row(
                    commit_drift_unchecked="yes",
                    verification=_verification(rec={"a": 1}),
                )
            ],
            v={},
        ),
        _c(
            "earlier unread, verification not a dict",
            [_row(commit_drift_unread=True, verification="v")],
            v={},
        ),
        _c(
            "earlier unread, recommendation missing",
            [_row(commit_drift_unread=True, verification={"status": "fresh"})],
            v={"rec": "x"},
        ),
        _c(
            "verdict kept, remote",
            [_row(verification=_verification("remote"))],
            v={"sv": "spot_check_required"},
        ),
        _c(
            "verdict kept, trust unavailable",
            [_row(trust_unavailable=True)],
            v={"sv": "spot_check_required"},
        ),
        _c(
            "trust unavailable falsy",
            [_row(trust_unavailable=0)],
            v={"sv": "spot_check_required"},
        ),
        _c(
            "verification missing",
            [_row(verification=_DROP)],
            v={"sv": "spot_check_required"},
        ),
        _c(
            "verification None",
            [_row(verification=None)],
            v={"sv": "spot_check_required"},
        ),
        _c(
            "verification a text",
            [_row(verification="fresh")],
            v={"sv": "spot_check_required"},
        ),
        _c(
            "status not a text",
            [_row(verification={"status": 1})],
            v={"sv": "spot_check_required"},
        ),
        # ENG-301: the stamp was cleared between the search and the load;
        # the row keeps the block the search built.
        _c(
            "stamp cleared, earlier verification kept",
            [_row()],
            v={"rec": "never verified", "sv": "spot_check_required"},
        ),
        _c("body over a body", [_row(body="old body")], v={}),
    ]


def _legs_cases() -> list[dict[str, Any]]:
    homed = {"repo": "u", "wr": "/w/h"}
    rec = {"claims": [CLAIM], "body": "see src/a.py", "origin": homed}
    caller = {"cwd": "/w/a", "repo": "u"}

    def leg(n: str, **kw: Any) -> dict[str, Any]:
        base = {
            "n": n,
            "out": [_row(**kw.pop("row", {}))],
            "ids": [TOP],
            "et": True,
            "caller": caller,
            "adm": [],
            "anc": None,
            "passes": {},
            "rec": rec,
            "pd": None,
            "unstamped": False,
        }
        base.update(kw)
        return base

    return [
        leg("counted at the caller", passes={"/w/a": {"look": {TOP: {"drift": 2}}}}),
        leg(
            "counted, zero",
            passes={"/w/a": {"look": {TOP: {"drift": 0}}}},
            row=_DRIFTED,
        ),
        leg(
            "unread at the caller",
            passes={"/w/a": {"look": {TOP: {"unread": "timeout"}}}},
            row=_DRIFTED,
        ),
        leg(
            "unread, shallow",
            passes={"/w/a": {"look": {TOP: {"unread": "shallow"}}}},
            pd=_PD,
        ),
        leg(
            "no leg at the caller",
            passes={"/w/a": {"look": {TOP: "n"}}},
            row={
                "commit_drift_unread": True,
                "verification": _verification(rec=_UNREAD_TEXT),
            },
        ),
        leg("unchecked, no home", adm=[TOP], anc={TOP: None}),
        leg(
            "unchecked, no history at home",
            adm=[TOP],
            anc={TOP: {"root": "/w/h", "rule": "home_checkout"}},
            passes={"/w/h": {"ha": False}},
        ),
        leg(
            "counted at home",
            adm=[TOP],
            anc={TOP: {"root": "/w/h", "rule": "home_checkout"}},
            passes={"/w/h": {"look": {TOP: {"drift": 1}}}},
            pd={
                "missing": ["src/b.py"],
                "claim_anchored_missing": ["src/b.py"],
                "anchor": "home_checkout",
            },
        ),
        leg("no legs: no caller, no anchoring", caller=None, adm=None),
        leg("legs inactive: no admission", adm=None, pd={"verified": ["src/a.py"]}),
        leg("a pass raises", passes={"/w/a": {"raise": {"lookup": ["RuntimeError"]}}}),
        leg(
            "the caller's pass raises opening",
            passes={"/w/a": {"raise": {"open": ["RuntimeError"]}}},
        ),
        leg(
            "the store raises",
            passes={
                "/w/a": {
                    "look": {TOP: {"drift": 1}},
                    "raise": {"store": ["RuntimeError"]},
                }
            },
        ),
        leg(
            "a deadline in the lookup",
            passes={"/w/a": {"raise": {"lookup": ["ReadDeadline"]}}},
        ),
        # ENG-301 on the real verdict: the record's stamp is gone, the row
        # keeps the verification block the search built.
        leg(
            "stamp cleared, earlier verification kept",
            unstamped=True,
            passes={"/w/a": {"look": {TOP: {"drift": 2}}}},
        ),
        leg("not fired", row={"relevance": "low"}),
        leg("record gone", load={"raise": "TombstonedError"}),
    ]


def _file(rows: list[dict[str, Any]], texts: list[str]) -> bytes:
    return jsonl([{"k": "header", "count": len(rows), "texts": texts}, *rows])


def generate() -> dict[str, bytes]:
    texts: list[str] = []
    rows = [_scripted_case(c, texts) for c in _scripted_cases()]
    return {"handler_search_expand.jsonl": _file(rows, texts)}


def generate_posix() -> dict[str, bytes]:
    texts: list[str] = []
    rows = [_legs_case(c, texts) for c in _legs_cases()]
    return {"handler_search_expand_posix.jsonl": _file(rows, texts)}
