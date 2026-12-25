"""Fixtures: the declared moves and merges of `membership_declare`
(``membership_declare_moves.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership_declare/``. This pins
`_merge` (through `Membership.merge` and directly), `_merging_projects`,
`_rehome_checkout`, `_move_checkout`, `_join_checkout`, `_absorb`,
`_unmerge`, `_split`, `parts_in`, `_reparent_parts` and `_move_record`
over the real `Membership` on `_Moves`: the recording store of
`gen_membership_shared_heal` (`_LogStub`) whose ``membership_log``
filters the case's log rows by kind and by ``seq > since_seq`` as
`Store.membership_log` does, which also puts homes keyed by record id,
with a token writer that records the checkout it is given and answers a
token written.

Each case holds ``f`` (the function), ``tables`` (the name of one of
the header's table sets, ``sets``, with ``homes`` replacing its homes
where the case names them), ``log`` (``[kind, payload]`` pairs, seq from
1, or ``"world"`` for the header's ``log``; a payload is a text or
``{"$r": [head, unit, n, tail]}`` for ``head + unit * n + tail``), ``k``
(the checkout argument's id, read before the calls are recorded), ``a``
(the other arguments), ``fail`` (a store call made to fail, ``[method,
n]``), and what it gave: ``o`` the answer (a project as its row, a part
as ``[row, file_id, dir]``) or ``{"raised": [class, text]}`` (the text
kept for KeyError and the store's error), ``calls`` the store calls in
order, ``rows`` the model's collected row numbers and ``w`` the token
writer's calls, each ``[checkout, project, token_status]``. A checkout
row is spelled ``{"$k": {column: value}}`` and a project row ``{"$p":
{column: value}}``, the columns that differ from the header's ``k`` and
``p``.

Not gated: every id and path is ASCII, and no payload nests near the
decoder's recursion limit (that outcome follows the Python release; the
robustness test covers it).
"""

from __future__ import annotations

import json
from typing import Any

from bettermemory import membership as mm
from bettermemory import membership_declare as md
from bettermemory.log import LogRow
from bettermemory.membership_rows import _project_row

from ._common import jsonl
from .gen_membership_core import _k, _now, _raised, _spelled, _v
from .gen_membership_rows import _CHECKOUT, _PROJECT, enc
from .gen_membership_shared_heal import _LogStub

_HOME_KEY = "record_id"


class _Moves(_LogStub):
    """`_LogStub` whose log is filtered as the store filters it, and
    which puts homes keyed by their record id."""

    def __init__(self, tables: Any, log: list[list[str]], fail: Any) -> None:
        super().__init__(tables, log)
        self.fail = fail

    def membership_log(
        self, kinds: Any = None, *, since_seq: int = 0, checkout: Any = None
    ) -> list[Any]:
        self._note("log", None if kinds is None else list(kinds), checkout)
        return [
            LogRow(i + 1, "t", None, k, p, "", "")
            for i, (k, p) in enumerate(self.log_rows)
            if (kinds is None or k in kinds) and i + 1 > since_seq
        ]

    def put_membership(self, kind: str, row: Any, *, session: Any = None) -> Any:
        if kind != "home":
            return super().put_membership(kind, row, session=session)
        self._note("put", kind, dict(row), session)
        rows_ = self.tables.setdefault("homes", [])
        for i, r in enumerate(rows_):
            if r.get(_HOME_KEY) == row.get(_HOME_KEY):
                rows_[i] = dict(row)
                break
        else:
            rows_.append(dict(row))
        return self._written()


def _p(pid: str, **kw: Any) -> dict[str, Any]:
    return {**_PROJECT, "id": pid, "name": pid.lower(), **kw}


def _bound(payload: Any) -> list[str]:
    return ["project_file_bound", json.dumps(payload)]


def _z(v: Any) -> Any:
    """A checkout row spelled ``{"$k": {column: value}}`` against
    `_CHECKOUT`, a project row ``{"$p": {column: value}}`` against
    `_PROJECT`: the columns that differ, where the row has the base's
    columns in its order."""
    if isinstance(v, list):
        return [_z(x) for x in v]
    if not isinstance(v, dict):
        return v
    pairs = v.get("$d")
    if isinstance(pairs, list) and len(v) == 1:
        for tag, row in (("$k", _CHECKOUT), ("$p", _PROJECT)):
            base = enc(row)["$d"]
            if [p[0] for p in pairs] == [p[0] for p in base]:
                was = dict((k, x) for k, x in base)
                return {tag: {k: x for k, x in pairs if was[k] != x}}
    return {k: _z(x) for k, x in v.items()}


def _text(v: Any) -> str:
    """A payload: a text, or ``{"$r": [head, unit, n, tail]}`` for
    `head + unit * n + tail`."""
    if isinstance(v, str):
        return v
    head, unit, n, tail = v["$r"]
    return str(head + unit * n + tail)


def _out(v: Any) -> Any:
    if isinstance(v, mm.Project):
        return _project_row(v)
    if isinstance(v, tuple):
        return [_out(x) for x in v]
    if isinstance(v, list):
        return [_out(x) for x in v]
    return v


def _call(m: mm.Membership, case: dict[str, Any], k: Any) -> Any:
    f = case["f"]
    a = case.get("a", [])
    if f == "merge":
        return m.merge(a[0], a[1], evidence=a[2])
    if f == "merge_in":
        return md._merge(m, a[0], a[1], evidence=a[2])
    if f == "merging":
        return md._merging_projects(m, m.project(a[0]))
    if f == "rehome":
        return md._rehome_checkout(m, k, a[0], a[1], parts=set(a[2]))
    if f == "move":
        return md._move_checkout(m, k, a[0], a[1])
    if f == "join":
        return md._join_checkout(m, k, a[0], a[1])
    if f == "absorb":
        return md._absorb(m, k, a[0], a[1], said=a[2])
    if f == "unmerge":
        return md._unmerge(m, a[0], a[1])
    if f == "split":
        return md._split(m, k, a[0], a[1])
    if f == "parts":
        return md.parts_in(m, a[0])
    if f == "reparent":
        parts = md.parts_in(m, k.id)
        return md._reparent_parts(m, k, parts, a[0], a[1], a[2])
    if f == "move_record":
        return md._move_record(m, a[0], a[1], a[2])
    raise AssertionError(f)


def _tables(case: dict[str, Any]) -> dict[str, Any]:
    tables = dict(_SETS[case["tables"]])
    if "homes" in case:
        tables["homes"] = case["homes"]
    return tables


def _log(case: dict[str, Any]) -> list[list[str]]:
    log = case.get("log", [])
    if log == "world":
        log = _LOG
    return [[kind, _text(p)] for kind, p in log]


def _run(case: dict[str, Any]) -> dict[str, Any]:
    stub = _Moves(_tables(case), _log(case), None)
    writes: list[Any] = []

    def writer(k: Any) -> Any:
        writes.append([k.id, k.project, k.token_status])
        return ("TOKNEW", "written")

    m = mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        token_writer=writer,
        liveness=lambda k, v: "gone" if v.path.startswith("/gone") else "live",
        now=lambda: _now(["2026-03-04T05:06:07", 0]),
        session="S1",
    )
    k = m.checkout(case["k"]) if "k" in case else None
    stub.log.clear()
    stub.calls.clear()
    stub.fail = case.get("fail")
    out = dict(case)
    if "homes" in case:
        out["homes"] = enc(case["homes"])
    try:
        out["o"] = enc(_out(_call(m, case, k)))
    except Exception as e:  # noqa: BLE001
        out["o"] = _raised(e)
    out["calls"] = enc(stub.log)
    out["rows"] = list(m._rows)
    out["w"] = writes
    return _z(out)


# -- merges -------------------------------------------------------------------------------

# A folder tenant P1 holding the non-boundary source P2 and the projects
# around it; P20 and P21 are destinations (P20 a boundary, P21 not).
_TENANT = [
    _p("P1", folder=1, boundary=1, tenant="P1"),
    _p("P2", parent="P1", tenant="P1", provisional="K7"),
    _p("P3", parent="P2", tenant="P1"),
    _p("P4", parent="P3", tenant="P1"),
    _p("P5", parent="P2", boundary=1, tenant="P5"),
    _p("P6", parent="P5", tenant="P5"),
    _p("P7", parent="P1", tenant="P1"),
    _p("P9", parent="P2", boundary=1, tenant="P1"),
    _p("P8", parent="P9", tenant="P1"),
    _p("P10", parent="P2", tenant="P1", merged_into="P1"),
    _p("P12", merged_into="P1"),
    _p("P11", parent="P2", tenant="P12"),
    _p("P13", parent="P2", tenant="P1", folder=1),
    _p("P20", boundary=1, tenant="P20"),
    _p("P21", parent="P1", tenant="P1"),
    _p("P22", merged_into="P20"),
]

# A boundary source Q2 with its tenant rows, some with no parent link.
_BOUNDARY = [
    _p("Q1", folder=1, boundary=1, tenant="Q1"),
    _p("Q2", parent="Q1", boundary=1, tenant="Q2"),
    _p("Q3", parent="Q2", tenant="Q2"),
    _p("Q4", tenant="Q2"),
    _p("Q5", parent="Q2", boundary=1, tenant="Q5"),
    _p("Q6", parent="Q2", tenant="Q2", merged_into="Q3"),
    _p("Q7", parent="Q5", tenant="Q5"),
    _p("Q8", tenant="Q9"),
    _p("Q9", merged_into="Q2"),
    _p("Q10", parent="Q3", tenant="Q2", provisional="K1"),
    _p("Q20", parent="Q1", tenant="Q1"),
    _p("Q21", boundary=1, tenant="Q21"),
    _p("Q22"),
    _p("Q23", parent="Q20", tenant="Q1"),
]


def _merge_cases() -> list[dict[str, Any]]:
    t = "tenant"
    b = "boundary"
    ev = "declaration:u"
    out: list[dict[str, Any]] = [
        {"f": "merge", "tables": t, "a": ["P2", "P20", ev]},
        {"f": "merge", "tables": t, "a": ["P2", "P21", ev]},
        {"f": "merge", "tables": t, "a": ["P2", "P22", ev]},
        {"f": "merge", "tables": t, "a": ["P10", "P20", ev]},
        {"f": "merge", "tables": t, "a": ["P2", "P2", ev]},
        {"f": "merge", "tables": t, "a": ["P10", "P1", ev]},
        {"f": "merge", "tables": t, "a": ["P3", "P2", ev]},
        {"f": "merge", "tables": t, "a": ["P5", "P20", ev]},
        {"f": "merge", "tables": t, "a": ["P99", "P20", ev]},
        {"f": "merge", "tables": t, "a": ["P2", "P99", ev]},
        {"f": "merge", "tables": t, "a": ["P1", "P20", ev]},
        {"f": "merge", "tables": t, "a": ["P2", "P20", ev], "fail": ["put", 2]},
        {"f": "merge", "tables": t, "a": ["P2", "P20", ev], "fail": ["record", 1]},
        {"f": "merge", "tables": b, "a": ["Q2", "Q20", ev]},
        {"f": "merge", "tables": b, "a": ["Q2", "Q21", ev]},
        {"f": "merge", "tables": b, "a": ["Q2", "Q22", ev]},
        {"f": "merge", "tables": b, "a": ["Q2", "Q23", ev]},
        {"f": "merge", "tables": b, "a": ["Q9", "Q20", ev]},
        {"f": "merge", "tables": b, "a": ["Q2", "Q99", ev]},
        {"f": "merge", "tables": b, "a": ["Q3", "Q20", ev]},
        {"f": "merge", "tables": b, "a": ["Q10", "Q21", ev]},
        # What was used in the folders of the one that becomes a boundary.
        {"f": "merge", "tables": "used", "a": ["P1", "P2", ev]},
        {"f": "merge", "tables": "used", "a": ["P1", "P3", ev]},
        {"f": "merge", "tables": "used", "a": ["P2", "P3", ev]},
        {"f": "merge", "tables": "empty", "a": ["P1", "P2", ev]},
        {"f": "merge_in", "tables": t, "a": ["P2", "P20", ev]},
        {"f": "merge_in", "tables": b, "a": ["Q2", "Q20", ev]},
    ]
    for src in ["P1", "P2", "P3", "P5", "P9", "P13", "P21"]:
        out.append({"f": "merging", "tables": t, "a": [src]})
    for src in ["Q1", "Q2", "Q3", "Q5", "Q22"]:
        out.append({"f": "merging", "tables": b, "a": [src]})
    out.append({"f": "merging", "tables": t, "a": ["P99"]})
    return out


# -- checkouts, homes and parts -------------------------------------------------------------

_WORLD_PROJECTS = [
    _p("P1", folder=1, boundary=1, tenant="P1"),
    _p("P2", tenant="P2", boundary=1),
    _p("P3", parent="P1", tenant="P1"),
    _p("P4", parent="P1", tenant="P1"),
    _p("P5", parent="P9", tenant="P1"),
    _p("P6", parent="P7", tenant="P1"),
    _p("P7", merged_into="P1"),
    _p("P8", parent="P1", merged_into="P3"),
    _p("P9", tenant="P1"),
    _p("P10", parent="P1", tenant="P1"),
    _p("P11", parent="P1", tenant="P1"),
    _p("P12", parent="P1", tenant="P1"),
    _p("P13", provisional="K3", tenant="P2"),
    _p("P14", provisional="K4"),
    _p("P15", merged_into="global"),
    _p("P16", merged_into="P2"),
    _p("P17", provisional=""),
]

_WORLD: dict[str, list[dict[str, Any]]] = {
    "projects": _WORLD_PROJECTS,
    "checkouts": [
        _k("K1", "P1"),
        _k("K2", "P1"),
        _k("K3", "P13"),
        _k("K4", "P14"),
        _k("K5", "P14"),
        _k("K6", "P16", kind="unresolved"),
        _k("K7", "P10"),
        _k("K8", "P17", kind="bare"),
        _k("K9", "P10", git_dir=None),
    ],
    "project_files": [
        {"file_id": "F1", "project": "P3"},
        {"file_id": "F2", "project": "P4"},
        {"file_id": "F3", "project": "P5"},
        {"file_id": "F6", "project": "P6"},
        {"file_id": "F8", "project": "P8"},
        {"file_id": "7", "project": "P10"},
        {"file_id": "True", "project": "P11"},
        {"file_id": "1e+16", "project": "P12"},
        {"file_id": "[1]", "project": "P11"},
    ],
    "homes": [
        {"record_id": "R1", "checkout": "K1", "project": "P1", "rule": "first"},
        {"record_id": "R2", "checkout": "K1", "project": "P3", "rule": "x"},
        {"record_id": "R3", "checkout": "K1", "project": "P8", "rule": "y"},
        {"record_id": "R4", "checkout": "K2", "project": "P1", "rule": "z"},
        {"record_id": "R5", "project": "P1", "checkout": "K1", "rule": 7, "n": 1},
        {"record_id": "R6", "checkout": "K1", "project": "P1", "rule": None},
        {"record_id": "R7", "checkout": "K3", "project": "P13", "rule": "u"},
    ],
}

_LOG = [
    _bound({"checkout": "K1", "file_id": "F1", "dir": "/w/r/a"}),
    ["checkout_registered", json.dumps({"checkout": "K1", "file_id": "F6"})],
    _bound({"checkout": "K2", "file_id": "F2", "dir": "/w/r/b"}),
    _bound({"checkout": "K1", "file_id": "F1", "dir": "/w/r/a2"}),
    _bound({"checkout": "K1", "file_id": "F8", "dir": "/w/r/a3"}),
    _bound({"checkout": "K1", "file_id": "F3", "dir": "/w/r/c"}),
    _bound({"checkout": "K1", "file_id": "F6", "dir": ""}),
    _bound({"checkout": "K1", "file_id": 7, "dir": "/w/r/n"}),
    _bound({"checkout": "K1", "file_id": 1.5, "dir": "/w/r/f"}),
    _bound({"checkout": "K1", "file_id": ""}),
    _bound({"checkout": "K1", "file_id": None}),
    _bound({"checkout": "K1", "file_id": 0}),
    _bound({"checkout": "K1", "file_id": 0.0}),
    _bound({"checkout": "K1", "file_id": False}),
    _bound({"checkout": "K1"}),
    _bound({"checkout": "K1", "file_id": "F9"}),
    _bound([1, 2]),
    _bound("K1"),
    ["project_file_bound", "null"],
    ["project_file_bound", "NaN"],
    _bound({"checkout": ["K1"], "file_id": "F2"}),
    _bound({"checkout": None, "file_id": "F2"}),
    ["project_file_bound", '{"checkout": "K1", "file_id": "F2", "checkout": "K2"}'],
    _bound({"checkout": "K1", "file_id": True, "dir": True}),
    _bound({"checkout": "K1", "file_id": 1e16, "dir": 2.5}),
    _bound({"checkout": "K1", "file_id": [1], "dir": [0]}),
]


def _w(f: str, **kw: Any) -> dict[str, Any]:
    case: dict[str, Any] = {"f": f, "tables": "world", "log": "world"}
    case.update(kw)
    return case


def _parts_cases() -> list[dict[str, Any]]:
    bad = [
        "{bad",
        {"$r": ['{"checkout": "K1", "file_id": ', "1", 4301, "}"]},
        "",
        '{"checkout": "K1"} x',
        "﻿{}",
    ]
    out = [
        _w("parts", a=["K1"]),
        _w("parts", a=["K2"]),
        _w("parts", a=["K7"]),
        _w("parts", a=["K404"]),
        _w("parts", a=["K1"], log=[]),
        _w(
            "parts",
            a=["K1"],
            log=[
                _bound({"checkout": "K1", "file_id": "F2", "dir": "/w/r/b"}),
                *_LOG[:8],
            ],
        ),
    ]
    for text in bad:
        out.append(_w("parts", a=["K1"], log=[_LOG[0], ["project_file_bound", text]]))
    # A malformed payload of another kind is never read.
    out.append(_w("parts", a=["K1"], log=[["checkout_registered", "{bad"], _LOG[0]]))
    return out


def _rehome_cases() -> list[dict[str, Any]]:
    by = "declaration:u"
    homes = _WORLD["homes"]
    out = [
        _w("rehome", k="K1", a=["P2", by, ["P3"]]),
        _w("rehome", k="K1", a=["P2", by, []]),
        _w("rehome", k="K1", a=["P2", by, ["P1", "P3"]]),
        _w("rehome", k="K2", a=["P9", by, ["P8"]]),
        _w("rehome", k="K1", a=["P2", by, ["P3"]], fail=["put", 2]),
    ]
    for extra in [
        {"record_id": "R8", "checkout": "K1", "rule": "q"},
        {"record_id": "R8", "checkout": "K1", "project": "P1"},
        {"record_id": "R8", "checkout": "K1", "project": None, "rule": "q"},
        {"record_id": "R8", "checkout": "K1", "project": 5, "rule": 1.5},
        {"record_id": "R8", "checkout": "K1", "project": "P8", "rule": "q"},
        {"record_id": "R8", "checkout": "K1", "project": "global", "rule": "q"},
    ]:
        out.append(_w("rehome", k="K1", homes=[*homes, extra], a=["P2", by, ["P3"]]))
    # Records the checkout wrote that are not in its project any more
    # (`_moved_away`), and the parts it does not take along.
    for extra in [
        {"record_id": "R8", "checkout": "K1", "project": "global", "rule": "q"},
        {"record_id": "R8", "checkout": "K1", "project": "P2", "rule": "q"},
        {"record_id": "R8", "checkout": "K1", "project": "P3", "rule": "q"},
        {"record_id": "R8", "checkout": "K1", "project": "P3", "rule": "q|d:u:move"},
        {"record_id": "R8", "checkout": "K1", "project": "P1", "rule": "q|d:u:move"},
        {"record_id": "R8", "checkout": "K1", "project": "P3"},
    ]:
        out.append(_w("rehome", k="K1", homes=[*homes, extra], a=["P9", by, []]))
    return out


def _move_cases() -> list[dict[str, Any]]:
    by = "declaration:u"
    return [
        _w("move", k="K1", a=["P2", by]),
        _w("move", k="K1", a=["P16", by]),
        _w("move", k="K2", a=["P2", by]),
        _w("move", k="K1", a=["P2", by], log=[]),
        _w("join", k="K1", a=["P2", by]),
        _w("join", k="K1", a=["P1", by]),
        _w("join", k="K1", a=["P7", by]),
        _w("join", k="K3", a=["P2", by]),
        _w("join", k="K3", a=["P16", by]),
        _w("join", k="K6", a=["P1", by]),
        _w("join", k="K4", a=["P2", by]),
        _w("join", k="K3", a=["P99", by]),
        _w("reparent", k="K1", a=["P2", by, "project join"]),
        _w("reparent", k="K1", a=["P99", by, "project new"]),
        _w("reparent", k="K2", a=["P2", by, "project join"]),
        _w("split", k="K1", a=["mine", by]),
        _w("split", k="K3", a=["placeholder", by]),
        _w("split", k="K4", a=["shared", by]),
        _w("split", k="K8", a=["bare", by]),
        _w("split", k="K9", a=["nogit", by]),
        _w("split", k="K1", a=["mine", by], fail=["put", 3]),
        _w("split", k="K7", a=["seven", by], log=[]),
    ]


def _absorb_cases() -> list[dict[str, Any]]:
    by = "declaration:u"
    return [
        _w("absorb", k="K1", a=["P2", by, None]),
        _w("absorb", k="K1", a=["P2", by, "join them"]),
        _w("absorb", k="K1", a=["P1", by, None]),
        _w("absorb", k="K1", a=["P7", by, None]),
        _w("absorb", k="K3", a=["P16", by, "x"]),
        _w("absorb", k="K1", a=["P99", by, None]),
        _w("unmerge", a=["P16", by]),
        _w("unmerge", a=["P7", by]),
        _w("unmerge", a=["P1", by]),
        _w("unmerge", a=["P99", by]),
        _w("unmerge", a=["P15", by]),
        *(
            {"f": "unmerge", "tables": "undo", "log": log, "a": [target, by]}
            for target, log in [
                ("P2", _UNDO_LOG),
                ("P4", _UNDO_LOG),
                ("P2", [*_UNDO_LOG, _merged("P2", "evidence:H+R, the alias k")]),
                ("P2", _UNDO_LOG[:1]),
            ]
        ),
    ]


def _record_cases() -> list[dict[str, Any]]:
    by = "declaration:u"
    return [
        _w("move_record", a=["R1", "P2", by]),
        _w("move_record", a=["R1", "global", by]),
        _w("move_record", a=["R1", "P15", by]),
        _w("move_record", a=["R1", "P16", by]),
        _w("move_record", a=["R1", "P99", by]),
        _w("move_record", a=["R404", "P2", by]),
        _w("move_record", a=["R6", "P2", by]),
        _w("move_record", a=["R5", "P2", by]),
        _w(
            "move_record",
            a=["R8", "P2", by],
            homes=[{"record_id": "R8", "project": "P1"}],
        ),
        _w(
            "move_record",
            a=["R8", "P2", by],
            homes=[
                {"record_id": "R8", "project": "P1", "rule": "a"},
                {"record_id": "R8", "project": "P3", "rule": "b"},
            ],
        ),
    ]


#: A boundary P1, a folder P2 and a repository P3 with a clone in its folder,
#: and what was used in and beside them, here and on another machine.
_USED: dict[str, list[dict[str, Any]]] = {
    "projects": [
        _p("P1", boundary=1, tenant="P1"),
        _p("P2", folder=1),
        _p("P3"),
        _p("P4"),
        _p("P5"),
        _p("P6", tenant="P1"),
        _p("P7", boundary=1, tenant="P7"),
        _p("P8"),
    ],
    "checkouts": [
        _k("K1", "P2"),
        _k("K2", "P3"),
        _k("K3", "P4"),
        _k("K4", "P5"),
        _k("K5", "P7"),
        _k("K6", "P2", retired=1),
        _k("K7", "P8"),
        _k("K8", "P2", machine="M2"),
        _k("K9", "P2"),
        _k("K10", "P8"),
    ],
    "checkout_views": [
        _v("K1", "/w", 1),
        _v("K2", "/w/r", 1),
        _v("K3", "/w/r/in", 1),
        _v("K4", "/x", 1),
        _v("K5", "/w/walled", 1),
        _v("K6", "/x", 1),
        _v("K7", "/y", 1),
        _v("K8", "/y", 1, machine="M2"),
        _v("K9", "/gone", 1),
        _v("K10", "/gone/r", 2),
    ],
}

# A project merged by a declaration and used since: P4 into P2 into P1 into P0.
_UNDO: dict[str, list[dict[str, Any]]] = {
    "projects": [
        _p("P0"),
        _p("P1", merged_into="P0"),
        _p("P2", merged_into="P1"),
        _p("P3", parent="P0"),
        _p("P4", merged_into="P2"),
        _p("P5", parent="P2"),
    ],
    "checkouts": [
        _k("K1", "P2"),
        _k("K2", "P1"),
        _k("K3", "P4"),
        _k("K4", "P2", kind="unresolved"),
        _k("K5", "P2"),
    ],
    "project_files": [
        {"file_id": "F1", "project": "P3"},
        {"file_id": "F2", "project": "P5"},
    ],
    "homes": [
        {"record_id": "R1", "checkout": "K1", "project": "P2", "rule": "before"},
        {"record_id": "R2", "checkout": "K1", "project": "P1", "rule": "then"},
        {"record_id": "R3", "checkout": "K1", "project": "P0", "rule": "since"},
        {"record_id": "R4", "checkout": "K1", "project": "P0", "rule": "x|d:u:move"},
        {"record_id": "R5", "checkout": "K1", "project": "global", "rule": "x"},
        {"record_id": "R6", "checkout": "K2", "project": "P0", "rule": "theirs"},
        {"record_id": "R7", "checkout": "K3", "project": "P0", "rule": "further"},
        {"record_id": "R8", "checkout": "K4", "project": "P0", "rule": "unread"},
    ],
}


def _merged(pid: str, evidence: str) -> list[str]:
    return ["project_merged", json.dumps({"project": pid, "evidence": evidence})]


_UNDO_LOG = [
    _bound({"checkout": "K1", "file_id": "F1", "dir": "/w/r/a"}),
    _bound({"checkout": "K1", "file_id": "F2", "dir": "/w/r/b"}),
    _merged("P4", "declaration:u"),
    _merged("P2", "declaration:u"),
    _merged("P1", "evidence:H+R"),
]

_SETS: dict[str, dict[str, Any]] = {
    "used": _USED,
    "empty": {},
    "tenant": {"projects": _TENANT},
    "boundary": {"projects": _BOUNDARY},
    "undo": _UNDO,
    "world": _WORLD,
}


def _cases() -> list[dict[str, Any]]:
    return [
        *_merge_cases(),
        *_parts_cases(),
        *_rehome_cases(),
        *_move_cases(),
        *_absorb_cases(),
        *_record_cases(),
    ]


def generate() -> dict[str, bytes]:
    header = {
        "f": "header",
        "k": enc(_CHECKOUT),
        "p": enc(_PROJECT),
        "sets": {name: _z(_spelled(t)) for name, t in sorted(_SETS.items())},
        "log": _LOG,
    }
    rows = [_run(c) for c in _cases()]
    return {"membership_declare_moves.jsonl": jsonl([header, *rows])}
