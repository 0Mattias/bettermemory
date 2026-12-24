"""Fixture: `admission.Admission` as one request's stateful handle
(`admission.py` 166-385): `nothing`, `in_project`, `on`, `project_home`,
`prime`, `home`, `admits`, `admits_project`, `admits_row`, `row_relation`, `admits_id`,
`admitted_ids`, `relation`, `same_project`, `drift_counts`, `counted`,
`admitted_projects` and `admits_global`, with the homes reads each call
makes.

The membership model is `membership.Membership` over the recording store
of `gen_membership_queries` (`_Scoped`): a table set of ``projects``,
``homes`` and ``scoped`` (the declared scopes of global records). Every
read the store logs is recorded where it reads the homes: ``["rows",
"homes", ...]`` and ``["scopes", ids]``. The project reads are not
recorded: the reference reads the projects through the same model, where
the native build's handle reads them through a read of its own, again
after each homes read as the reference's model does.

A case is a caller (its resolution's ``outcome``, ``project``,
``checkout``, ``rule``, ``chain`` and ``tenant``; ``null`` where the
resolution raised), whether a model is given, an injected failure of the
store (``["scopes", n]``: the n-th scopes read raises; ``["rows", 1]``:
the first rows read, the homes rows of the first prime, raises) and its
steps over
handles numbered in order of making: handle 0 on ``search_unscoped``;
``alias`` names handle ``h`` again (the native clone); ``on`` makes a
handle on another surface; an argument ``"*"`` is the header's
``every`` list for the op. Each step is ``{"h", "op", "a", "o", "log"}``
(``log`` left out where the step read nothing); an answer that raised is
the outcome ``{"raised": [class, null]}`` (the class only: the store's
message is the store's). ``pool`` is the table the search pool's filters take, on
``pool_prefilter``: `admits_project` of each of the header's
``homes_projects`` (``global`` and every project a homes row names), and
`admits_row` of a global record with each of its ``scope_lists``.

One file, ``admission_handle.jsonl``, not gated: every name is ASCII, and
no answer follows the interpreter or the platform.
"""

from __future__ import annotations

from datetime import datetime, timezone
from typing import Any

from bettermemory import membership as mm
from bettermemory.admission import Admission

from ._common import jsonl
from .gen_membership_core import _spelled
from .gen_membership_queries import _home, _p, _Scoped
from .gen_membership_rows import enc

_PROJECTS = [
    _p("P001", "alpha"),
    _p("P002", "beta", merged_into="P001"),
    _p("P003", "gamma", parent="P001"),
    _p("P004", "limbo", provisional="indeterminate"),
    _p("P005", "other", tenant="T2"),
    _p("P006", "plain", provisional="settled"),
    _p("P007", "kid", parent="P003", tenant="T1"),
]


def _h(rid: str, project: str) -> dict[str, Any]:
    return {
        "record_id": rid,
        "kind": "memory",
        "project": project,
        "checkout": "K1",
        "rule": "file",
        "decided": "2026-01-01T00:00:00Z",
    }


_TABLES: dict[str, list[dict[str, Any]]] = {
    "projects": _PROJECTS,
    "homes": [
        _h("R1", "P001"),
        _h("R2", "P002"),
        _h("R3", "P003"),
        _h("R4", "global"),
        _h("R5", "global"),
        _h("R6", "P004"),
        _h("R7", "PX"),
        _h("R8", "P005"),
        _h("R9", "global"),
        _h("R10", "P006"),
        _h("R11", "P007"),
    ],
    "scoped": [
        {"id": "R4", "scopes": ["projects:alpha"]},
        {"id": "R9", "scopes": ["x", "projects:GAMMA"]},
        {"id": "R1", "scopes": ["projects:beta"]},
    ],
}

#: Every record asked: each home, one with no row, and one asked twice.
_IDS = ["R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9", "R10", "R11", "R0"]
_RECORDED = [
    "P001",
    "P002",
    "P003",
    "P004",
    "P005",
    "P006",
    "P007",
    "PX",
    "global",
    None,
]
_SCOPE_LISTS: list[list[str]] = [
    [],
    ["projects:alpha"],
    ["projects:ALPHA", "x"],
    ["projects:beta"],
    ["projects:gamma"],
    ["projects:kid"],
    ["projects:other"],
    ["projects:"],
    ["projects:nobody"],
    ["x", "projects:GAMMA"],
]
_SURFACES = list(mm.SURFACES)


def _caller(
    outcome: str, project: str | None, chain: list[str], tenant: str | None = None
) -> dict[str, Any]:
    return {
        "outcome": outcome,
        "project": project,
        "checkout": "K1" if project is not None else None,
        "rule": "file",
        "chain": chain,
        "tenant": tenant,
    }


_CALLERS: list[tuple[str, dict[str, Any] | None, bool]] = [
    ("raised", None, True),
    ("no_model", _caller("silent", "P001", ["P001"]), False),
    ("indeterminate", _caller("indeterminate", None, []), True),
    ("deferred", _caller("deferred", "P004", ["P004"]), True),
    ("no_project", _caller("ask", None, []), True),
    ("global", _caller("global", "global", []), True),
    ("alpha", _caller("silent", "P001", ["P001"]), True),
    ("gamma", _caller("silent", "P003", ["P003", "P001"]), True),
    ("kid", _caller("silent", "P007", ["P007", "P003", "P001"], "T1"), True),
    ("other", _caller("silent", "P005", ["P005"], "T2"), True),
    ("limbo", _caller("silent", "P004", ["P004"]), True),
    ("unknown", _caller("new", "PX", []), True),
]


#: The callers before this one are admitted nothing (`nothing` is set):
#: their answers are swept on two surfaces only, every other on all seven.
_FIRST_ADMITTED = 5
_FEW = ["search_unscoped", "pool_prefilter"]


def _resolution(c: dict[str, Any] | None) -> mm.Resolution | None:
    if c is None:
        return None
    return mm.Resolution(**{**c, "chain": tuple(c["chain"])})


def _project_home(h: mm.Home) -> Any:
    return {
        "project": h.project,
        "chain": list(h.chain),
        "tenant": h.tenant,
        "unresolved": h.unresolved,
        "named": sorted(h.named),
    }


def _bits(answers: Any) -> str:
    """Booleans in order, ``1`` for True."""
    return "".join("1" if b else "0" for b in answers)


def _answer(handles: list[Admission], a_: Admission, op: str, a: Any) -> Any:  # noqa: C901, PLR0911
    if op == "alias":
        handles.append(a_)
        return len(handles) - 1
    if op == "on":
        handles.append(a_.on(a))
        return len(handles) - 1
    if op == "nothing":
        return a_.nothing
    if op == "in_project":
        return a_.in_project
    if op == "prime":
        a_.prime(iter(a))
        return None
    if op == "home":
        return _home(a_.home(a))
    if op == "admits":
        return a_.admits(a_.home(a))
    if op == "relation":
        return a_.relation(a_.home(a))
    if op == "admitted_ids":
        return a_.admitted_ids(a)
    if op == "counted":
        return sorted(a_.counted(a).ids)
    if op == "ids":
        return {
            "admits_id": _bits(a_.admits_id(r) for r in a),
            "same_project": _bits(a_.same_project(r) for r in a),
            "drift_counts": _bits(a_.drift_counts(r) for r in a),
        }
    if op == "relations":
        return [a_.relation(a_.home(r)) for r in a]
    if op == "admits_project":
        return [a_.admits_project(r) for r in a]
    if op == "admits_row":
        return [a_.admits_row(s, r) for s, r in a]
    if op == "row_relation":
        return [a_.row_relation(s, r) for s, r in a]
    if op == "project_home":
        return [_project_home(a_.project_home(r)) for r in a]
    if op == "admitted_projects":
        got = a_.admitted_projects()
        return None if got is None else sorted(got)
    if op == "admits_global":
        return a_.admits_global()
    raise ValueError(op)


_ROWS = [[s, r] for s in _SCOPE_LISTS for r in ("global", "P001", None)]

#: What an argument ``"*"`` stands for, by op (the header's ``every``).
_EVERY: dict[str, Any] = {
    "admitted_ids": _IDS,
    "counted": _IDS,
    "ids": _IDS,
    "relations": _IDS,
    "admits_project": _RECORDED,
    "admits_row": _ROWS,
    "row_relation": [[s, r] for s, r in _ROWS if r is not None],
    "project_home": [r for r in _RECORDED if r is not None],
}


def _steps(surfaces: list[str]) -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = [
        {"h": 0, "op": "nothing"},
        {"h": 0, "op": "in_project"},
        {"h": 0, "op": "prime", "a": ["R1", "R2", "R1", "R0"]},
        {"h": 0, "op": "home", "a": "R1"},
        {"h": 0, "op": "home", "a": "R0"},
        {"h": 0, "op": "alias"},
        {"h": 1, "op": "prime", "a": ["R1", "R3", "R3"]},
        {"h": 0, "op": "on", "a": "links"},
        {"h": 2, "op": "admits", "a": "R2"},
        {"h": 2, "op": "relation", "a": "R4"},
        {"h": 2, "op": "on", "a": "session_brief"},
        {"h": 3, "op": "home", "a": "R9"},
        {"h": 0, "op": "admitted_ids", "a": "*"},
        {"h": 1, "op": "counted", "a": "*"},
        {"h": 3, "op": "prime", "a": []},
        {"h": 0, "op": "relations", "a": "*"},
    ]
    for i, s in enumerate(surfaces):
        out.append({"h": 0, "op": "on", "a": s})
        h = 4 + 2 * i
        out.append({"h": h, "op": "ids", "a": "*"})
        out.append({"h": h, "op": "admits_project", "a": "*"})
        if s in ("search_unscoped", "session_brief"):
            out.append({"h": h, "op": "admits_row", "a": "*"})
        if s == "search_auto_scope":
            out.append({"h": h, "op": "row_relation", "a": "*"})
        out.append({"h": h, "op": "admitted_projects"})
        out.append({"h": h, "op": "admits_global"})
        out.append({"h": h, "op": "alias"})
    out.append({"h": 0, "op": "project_home", "a": "*"})
    return out


def _failing_steps() -> list[dict[str, Any]]:
    return [
        {"h": 0, "op": "prime", "a": ["R4", "R1"]},
        {"h": 0, "op": "home", "a": "R1"},
        {"h": 0, "op": "admitted_ids", "a": ["R4", "R1", "R9"]},
        {"h": 0, "op": "on", "a": "links"},
        {"h": 1, "op": "admits", "a": "R9"},
        {"h": 1, "op": "counted", "a": ["R9", "R3"]},
    ]


def _homes_reads(log: list[Any]) -> list[Any]:
    return [e for e in log if e[0] == "scopes" or (e[0] == "rows" and e[1] == "homes")]


def _pool(a_: Admission) -> Any:
    projects = sorted({str(r["project"]) for r in _TABLES["homes"]} | {"global"})
    lists = [list(s) for s in _SCOPE_LISTS]
    return {
        "projects": [a_.admits_project(p) for p in projects],
        "global_rows": [a_.admits_row(s, "global") for s in lists],
    }


def _case(
    name: str,
    caller: dict[str, Any] | None,
    with_model: bool,
    steps: list[dict[str, Any]],
    fail: Any = None,
) -> dict[str, Any]:
    stub = _Scoped(_TABLES, fail, False)
    m = mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        now=lambda: datetime(2026, 3, 4, 5, 6, 7, tzinfo=timezone.utc),
    )
    handles = [
        Admission("search_unscoped", _resolution(caller), m if with_model else None)
    ]
    done = []
    for s in steps:
        start = len(stub.log)
        out: dict[str, Any] = dict(s)
        try:
            a = _EVERY[s["op"]] if s.get("a") == "*" else s.get("a")
            out["o"] = _answer(handles, handles[s["h"]], s["op"], a)
        except Exception as e:  # noqa: BLE001
            out["o"] = {"raised": [type(e).__name__, None]}
        reads = _homes_reads(stub.log[start:])
        if reads:
            out["log"] = enc(reads)
        done.append(out)
    pool_handle = handles[0].on("pool_prefilter")
    return {
        "case": name,
        "caller": caller,
        "model": with_model,
        "fail": fail,
        "steps": done,
        "pool": _pool(pool_handle),
    }


def generate() -> dict[str, bytes]:
    cases = [
        _case(n, c, w, _steps(_SURFACES if i >= _FIRST_ADMITTED else _FEW))
        for i, (n, c, w) in enumerate(_CALLERS)
    ]
    alpha = _CALLERS[6][1]
    cases.append(_case("fail_first", alpha, True, _failing_steps(), ["scopes", 1]))
    cases.append(_case("fail_second", alpha, True, _failing_steps(), ["scopes", 2]))
    cases.append(_case("fail_rows", alpha, True, _failing_steps(), ["rows", 1]))
    header = {
        "case": "header",
        "tables": _spelled(_TABLES),
        "surfaces": _SURFACES,
        "cases": len(cases),
        "homes_projects": sorted(
            {str(r["project"]) for r in _TABLES["homes"]} | {"global"}
        ),
        "scope_lists": _SCOPE_LISTS,
        "every": _EVERY,
    }
    return {"admission_handle.jsonl": jsonl([header, *cases])}
