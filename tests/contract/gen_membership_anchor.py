"""Fixture: where a record's claims are read (``membership_anchor.jsonl``,
not gated).

The native build reads it in
``native/crates/bettermemory-core/src/membership/anchor.rs``. This pins
`membership_queries.anchor` and `translate` (359-449, with
`_view_is_live_here`), the two reads `verify_anchoring.Anchoring` makes of
the model beyond its rows.

One JSON object per line, keys sorted, ASCII. Each line is a case:
``tables`` (the recording store of ``gen_membership_core``, with
``declared_scopes`` over a ``scoped`` table as ``gen_membership_queries``
gives it), ``live`` (a state per view path; ``gone`` for a path it does
not name) and ``steps``. The model is machine ``M1``. A step holds ``op``
and ``a``:

- ``anchor``: ``id`` the record, ``caller`` null or ``[project,
  checkout]`` of the caller's resolution; ``o`` is ``[root, rule]``;
- ``translate``: ``path`` and ``caller``; ``o`` is ``[path, rule]``;

or ``o`` is the raise as ``gen_membership_core`` spells one. ``log``
holds the store's calls and ``lv`` the view paths whose liveness was
read, both in order. Nothing here depends on the Python release, the
Unicode data or the platform: `_rebase` picks its path rules from the
spelling, and a relative path is rebased under the working directory
``/cwd`` (`os.getcwd` replaced while the cases run).
"""

from __future__ import annotations

import os
from datetime import datetime, timezone
from typing import Any
from unittest import mock

from bettermemory import membership as mm

from ._common import jsonl
from .gen_membership_core import _raised, _spelled
from .gen_membership_queries import _Scoped
from .gen_membership_rows import _CHECKOUT, _PROJECT, _VIEW, enc


def _p(pid: str, **kw: Any) -> dict[str, Any]:
    return {**_PROJECT, "id": pid, "name": pid.lower(), **kw}


def _k(kid: str, project: str, **kw: Any) -> dict[str, Any]:
    return {**_CHECKOUT, "id": kid, "project": project, **kw}


def _v(kid: str, path: str, order: int, machine: str = "M1") -> dict[str, Any]:
    return {
        **_VIEW,
        "checkout": kid,
        "path": path,
        "seen_order": order,
        "machine": machine,
    }


def _h(rid: str, project: Any, checkout: Any = "K1") -> dict[str, Any]:
    return {
        "record_id": rid,
        "kind": "memory",
        "project": project,
        "checkout": checkout,
        "rule": "file",
        "decided": "2026-01-01T00:00:00Z",
    }


class _Run:
    def __init__(
        self, tables: dict[str, Any], live: dict[str, str], fail: Any = None
    ) -> None:
        self.stub = _Scoped(tables, fail, False)
        self.lv: list[str] = []

        def liveness(k: Any, v: Any) -> str:
            self.lv.append(v.path)
            return live.get(v.path, "gone")

        self.m = mm.Membership(
            self.stub,  # type: ignore[arg-type]
            "M1",
            liveness=liveness,  # type: ignore[arg-type]
            now=lambda: datetime(2026, 1, 1, tzinfo=timezone.utc),
        )

    def answer(self, op: str, a: dict[str, Any]) -> Any:
        who = a.get("caller")
        caller = (
            None
            if who is None
            else mm.Resolution("resolved", who[0], who[1], "stamped")
        )
        if op == "anchor":
            return list(self.m.anchor(a["id"], caller))
        if op == "translate":
            return list(self.m.translate(a["path"], caller))
        raise ValueError(op)


def _case(
    name: str,
    tables: dict[str, Any],
    steps: list[tuple[str, dict[str, Any]]],
    live: dict[str, str],
) -> dict[str, Any]:
    run = _Run(tables, live)
    out = []
    for op, a in steps:
        start = len(run.stub.log)
        run.lv = []
        try:
            o = enc(run.answer(op, a))
        except Exception as e:  # noqa: BLE001 - the raise is the record
            o = _raised(e)
        out.append(
            {"op": op, "a": a, "o": o, "log": enc(run.stub.log[start:]), "lv": run.lv}
        )
    return {"case": name, "tables": _spelled(tables), "live": live, "steps": out}


def _a(rid: str, caller: list[Any] | None = None) -> tuple[str, dict[str, Any]]:
    return ("anchor", {"id": rid, "caller": caller})


def _t(path: str, caller: list[Any] | None = None) -> tuple[str, dict[str, Any]]:
    return ("translate", {"path": path, "caller": caller})


_PROJECTS = [
    _p("P001"),
    _p("P002", merged_into="P001"),
    _p("P003"),
    _p("P004"),
]


def _tables() -> dict[str, Any]:
    return {
        "projects": _PROJECTS,
        "checkouts": [
            _k("K1", "P001"),
            _k("K2", "P001", kind="linked"),
            _k("K3", "P002"),
            _k("K4", "P001", machine="M2"),
            _k("K5", "P003"),
            _k("K6", "P003", kind="unresolved"),
            _k("K7", "P004", machine="M2"),
            _k("K8", "P004", kind="linked"),
            _k("K9", "P004"),
        ],
        "checkout_views": [
            _v("K1", "/w/one-old", 1),
            _v("K1", "/w/one", 2),
            _v("K2", "/w/two", 1),
            _v("K3", "/w/three", 1),
            _v("K4", "/far/four", 1, "M2"),
            _v("K5", "/w/five", 1),
            _v("K6", "/w/six", 1),
            _v("K7", "/far/seven", 1, "M2"),
            _v("K8", "/w/eight", 1),
            _v("K9", "/w/nine", 1),
        ],
        "homes": [
            _h("R1", "P001"),
            _h("R2", "P002", "K3"),
            _h("R3", "P001", None),
            _h("R4", "global"),
            _h("R5", "P001", "K4"),
            _h("R6", "P003", "K6"),
            _h("R7", "P001", "KX"),
            _h("R8", "P004", "K7"),
            _h("R9", "PX", None),
        ],
        "scoped": [{"id": "R4", "scopes": ["projects:p001"]}],
    }


_ALL_LIVE = {
    p: "live"
    for p in (
        "/w/one",
        "/w/two",
        "/w/three",
        "/w/five",
        "/w/six",
        "/w/eight",
        "/w/nine",
    )
}

_CALLERS: list[list[Any] | None] = [
    None,
    ["P001", "K2"],
    ["P002", "K3"],
    ["P003", "K5"],
    ["P001", None],
    [None, "K2"],
    ["P001", "KX"],
    ["P004", "K9"],
]


def _anchor_cases() -> list[dict[str, Any]]:
    ids = ["R0", "R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9"]
    every = [_a(r, c) for r in ids for c in _CALLERS]
    return [
        _case("anchor_all_live", _tables(), every, _ALL_LIVE),
        # the home checkout is gone: the caller's, then the project's
        _case(
            "anchor_home_gone",
            _tables(),
            every,
            {p: s for p, s in _ALL_LIVE.items() if p not in ("/w/one", "/w/three")},
        ),
        # an older view of the home checkout is the live one
        _case(
            "anchor_older_view",
            _tables(),
            [_a("R1"), _a("R3"), _a("R2", ["P001", "K1"])],
            {"/w/one-old": "live_legacy", "/w/eight": "live"},
        ),
        # only a linked checkout, then only the primary of two
        _case("anchor_linked_only", _tables(), every, {"/w/two": "live"}),
        _case(
            "anchor_order",
            _tables(),
            [_a("R8"), _a("R8", ["P004", "K8"]), _a("R8", ["P004", "K9"])],
            {"/w/eight": "live", "/w/nine": "live"},
        ),
        _case("anchor_nothing_live", _tables(), every, {}),
        _case(
            "anchor_other_states",
            _tables(),
            [_a("R1"), _a("R1", ["P001", "K2"])],
            {"/w/one": "moved", "/w/one-old": "unreachable", "/w/two": "foreign"},
        ),
    ]


def _translate_tables() -> dict[str, Any]:
    t = _tables()
    t["checkouts"] += [
        _k("KA", "P003"),
        _k("KB", "P003"),
        _k("KC", "P001"),
        _k("KD", "P003", machine="M2"),
        # another machine's checkouts, one with a view recorded here
        _k("KF", "P003", machine="M2"),
        _k("KE", "P004", machine="M2"),
        # a primary filed after one whose id sorts later
        _k("K0", "P004"),
    ]
    t["checkout_views"] += [
        # one path recorded for two checkouts, the second live here
        _v("KA", "/tie/app", 1),
        _v("KB", "/tie/app", 1),
        # a view inside another checkout's
        _v("KC", "/w/one/vendor/lib", 1),
        # another machine's spelling
        _v("K4", "C:\\src\\four", 2, "M2"),
        _v("KD", "/tie/app", 1, "M2"),
        _v("K1", "rel/one", 0),
        _v("KF", "/odd/app", 1, "M2"),
        _v("KE", "/odd/app", 1),
        _v("KE", "/odd/solo", 2),
        _v("K0", "/w/zero", 1),
    ]
    return t


_PATHS = [
    "",
    "/elsewhere/x.py",
    "/w/one",
    "/w/one/",
    "/w/one/src/a.py",
    "/w/one-old/src/a.py",
    "/w/one/../one/src/a.py",
    "/w/onex/src/a.py",
    "/w/one/vendor/lib/z.py",
    "/w/one/vendor/libz.py",
    "/w/two/b.py",
    "/w/three/c.py",
    "/far/four/d.py",
    "C:\\src\\four\\pkg\\d.py",
    "C:\\src\\four",
    "c:\\src\\four\\d.py",
    "C:/src/four/d.py",
    "/w/six/e.py",
    "/far/seven/f.py",
    "/tie/app/g.py",
    "rel/one/h.py",
    "rel/one",
    "/w/five/./i.py",
    "/odd/app/j.py",
    "/odd/solo/k.py",
]


def _translate_cases() -> list[dict[str, Any]]:
    live = {
        **_ALL_LIVE,
        "/w/one/vendor/lib": "live",
        "/odd/app": "live",
        "/odd/solo": "live",
    }
    every = [_t(p, c) for p in _PATHS for c in (None, ["P001", "K2"], ["P004", "K9"])]
    few = [_t(p, c) for p in _PATHS for c in _CALLERS[1:]]
    return [
        _case("translate_all_live", _translate_tables(), every, live),
        _case(
            "translate_tie",
            _translate_tables(),
            [_t("/tie/app/g.py"), _t("/tie/app")],
            {"/tie/app": "live"},
        ),
        _case(
            "translate_older_view",
            _translate_tables(),
            [_t("/w/one/src/a.py"), _t("/w/one-old/src/a.py"), _t("rel/one/h.py")],
            {"/w/one-old": "live"},
        ),
        _case(
            "translate_relative_live",
            _translate_tables(),
            [_t("/w/one/src/a.py"), _t("rel/one/h.py")],
            {"rel/one": "live"},
        ),
        _case("translate_callers", _translate_tables(), few, {"/w/two": "live"}),
        _case(
            "translate_project_order",
            _translate_tables(),
            [_t("/far/seven/f.py"), _t("/far/seven/f.py", ["P004", "K9"])],
            {"/w/eight": "live", "/w/nine": "live"},
        ),
        # two primaries of one project, the later row's id first
        _case(
            "translate_id_order",
            _translate_tables(),
            [_t("/far/seven/f.py"), _t("/odd/solo/k.py")],
            {"/w/nine": "live", "/w/zero": "live", "/odd/solo": "live"},
        ),
        _case("translate_nothing_live", _translate_tables(), every, {}),
        _case(
            "translate_no_checkouts", {"projects": _PROJECTS}, [_t("/w/one/a.py")], {}
        ),
    ]


def generate() -> dict[str, bytes]:
    with mock.patch.object(os, "getcwd", lambda: "/cwd"):
        cases = _anchor_cases() + _translate_cases()
    return {"membership_anchor.jsonl": jsonl(cases)}
