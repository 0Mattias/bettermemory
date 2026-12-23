"""Fixtures: rungs 5 and 6 at a first sighting (``membership_ask.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership/ask.rs``. This pins
`_content_candidates`, `_ask`, `_new` and `_display_name` of
`membership_resolve` over the real `Membership` on a recording store
(`_AskStub`: the store of `gen_membership_sight` with the ``proposal``
kind keyed by id), with `_observe` and `_caller` the stubs of
`gen_membership_sight._rungs`, which log their arguments and answer fixed
values, and a liveness that logs each read and answers the case's state
for the view's path (``gone`` where none is given).

A case holds ``f`` (``content``, ``ask``, ``new`` or ``name``),
``tables``, ``fail`` (``[method, n]``: the n-th store call of that
method raises), ``loc`` (a sighting as `gen_membership_ladder` spells
it, plus ``ts``, the token status, and ``me``, the manifest as ``[name,
[[path, size], ...]]``), ``states``, ``tenant`` and, for ``ask``,
``pids``, ``witnesses`` (``[[project, codes], ...]``), ``reason``,
``evidence``, ``enclosing`` and ``lines``; for ``new``, ``enclosing``
and ``lines``. It records ``o`` (the candidates, the name, ``[outcome,
project, checkout, rule]``, or ``{"raised": [class, text]}``) and
``calls``: the store, liveness and stub calls in order, so the minted
project, the registered checkout and view, the proposal with its
signature and line, and every log row are pinned as written.

The drawn row pins 1,000 calls of `_content_candidates` drawn by `_Lcg`
from ``seed``: ``count`` and the SHA-256 of their answers and calls in
order. No set's order reaches a row: the witnessed projects and the
stamps are only tested for membership, the candidates are sorted, and
the recording store logs a ``column_in`` sorted. Not gated: no file
system is read, nothing nests near the recursion limit, and the few
paths and names past ASCII (lone surrogates among them) are the cases'
own, written as code points (``$c``, through `_lossless` in the
inputs and `enc` in the answers), the same under every release and
system.
"""

from __future__ import annotations

import dataclasses
import hashlib
import json
from typing import Any

from bettermemory import membership as mm
from bettermemory import membership_resolve as mr
from bettermemory.membership_records import Manifest

from ._common import has_surrogate, jsonl
from .gen_membership_core import _now, _raised, _spelled
from .gen_membership_ladder import _bases, _k, _loc, _p, _v, _z
from .gen_membership_rows import _PROPOSAL, _Lcg, enc
from .gen_membership_sight import _rungs, _SightStub

_SEED = 20261208
_DRAWS = 1000


class _AskStub(_SightStub):
    """`_SightStub` with the ``proposal`` kind, keyed by id, as the stub of
    `gen_membership_legacy` adds it."""

    def put_membership(self, kind: str, row: Any, *, session: Any = None) -> Any:
        if kind != "proposal":
            return super().put_membership(kind, row, session=session)
        self._note("put", kind, dict(row), session)
        rows_ = self.tables.setdefault("proposals", [])
        for i, r in enumerate(rows_):
            if r.get("id") == row["id"]:
                rows_[i] = dict(row)
                break
        else:
            rows_.append(dict(row))
        return self._written()


def _location(spec: dict[str, Any]) -> Any:
    me = spec.get("me")
    return dataclasses.replace(
        _loc(spec),
        token_status=spec.get("ts", "present"),
        manifest=None
        if me is None
        else Manifest(me[0], tuple((p, size) for p, size in me[1])),
    )


# The inputs a case may hold text past ASCII in, written through `_lossless`.
_TEXTS = (
    "loc",
    "states",
    "tenant",
    "pids",
    "witnesses",
    "reason",
    "evidence",
    "enclosing",
    "lines",
)


def _lossless(v: Any) -> Any:
    """`v` as written: a text holding a surrogate as ``{"$c": code
    points}`` and a mapping with such a key as ``{"$d": [[key, value],
    ...]}``, everything else unchanged, so no lone surrogate reaches the
    file and a case with none is written as it is."""
    if isinstance(v, str):
        return {"$c": [ord(c) for c in v]} if has_surrogate(v) else v
    if isinstance(v, list):
        return [_lossless(x) for x in v]
    if isinstance(v, dict):
        if any(has_surrogate(k) for k in v):
            return {"$d": [[_lossless(k), _lossless(x)] for k, x in v.items()]}
        return {k: _lossless(x) for k, x in v.items()}
    return v


def _run(case: dict[str, Any]) -> dict[str, Any]:
    stub = _AskStub(case.get("tables", {}), [])
    stub.fail = case.get("fail")
    states = case.get("states", {})

    def liveness(k: Any, v: Any) -> str:
        stub.log.append(["liveness", k.id, v.path])
        return str(states.get(v.path, "gone"))

    m = mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        liveness=liveness,  # type: ignore[arg-type]
        now=lambda: _now(["2026-03-04T05:06:07", 0]),
    )
    _rungs(m, stub.log, case)
    # The rungs under test run as the class binds them; `_observe` and
    # `_caller` stay the stubs.
    del m._ask, m._new, m._content_candidates
    loc = _location(case.get("loc", {}))
    out = dict(case)
    out["tables"] = _spelled(case.get("tables", {}))
    for key in _TEXTS:
        if key in case:
            out[key] = _lossless(case[key])
    tenant = case.get("tenant")
    f = case["f"]
    try:
        if f == "content":
            out["o"] = enc(mr._content_candidates(m, loc, tenant))
        elif f == "name":
            out["o"] = mr._display_name(m, loc)
        else:
            if f == "ask":
                res = mr._ask(
                    m,
                    loc,
                    list(case.get("pids", [])),
                    {p: list(c) for p, c in case.get("witnesses", [])},
                    case["reason"],
                    case.get("evidence", ""),
                    list(case.get("enclosing", [])),
                    tenant,
                    list(case.get("lines", [])),
                )
            else:
                res = mr._new(
                    m,
                    loc,
                    list(case.get("enclosing", [])),
                    tenant,
                    list(case.get("lines", [])),
                    list(case.get("apart", [])),
                )
            out["o"] = enc([res.outcome, res.project, res.checkout, res.rule])
    except Exception as e:  # noqa: BLE001
        out["o"] = _raised(e)
    out["calls"] = enc(stub.log)
    return out


# -- the cases --------------------------------------------------------------------------

_E = [[f"f{i}", i] for i in range(10)]
# Lone surrogates, as a name, a tenant, a path at the root and a root.
_LONE = ["\ud800", "\udfff", "/\udc80", "/w/\udc80"]
_E2 = [["a", 1], ["b", 2]]
_MINE = ["r", _E2]
#: The repository's own project file, a boundary, and the row binding it.
_WALL = [["F1", "wall", "/w/r", True, None]]
_WALLED = {"project_files": [{"file_id": "F1", "project": "Q", "evidence": "e"}]}
_ST = ["description", 1, 2, 3, 4]
_ST2 = ["exclude", 5, 6, 7, 8]


def _mf(entries: list[Any], name: str = "r") -> dict[str, Any]:
    return {"name": name, "entries": entries}


def _projects(*extra: Any) -> list[Any]:
    return [_p(p) for p in ("P", "Q", "S")] + list(extra)


def _tables(**kw: Any) -> dict[str, Any]:
    return {"projects": kw.pop("projects", _projects()), **kw}


def _content(loc: Any = None, **kw: Any) -> dict[str, Any]:
    spec = {"me": _MINE} if loc is None else loc
    return {"f": "content", "loc": spec, **kw}


def _one(
    project: str = "P", entries: Any = None, *, path: str = "/w/o", **kw: Any
) -> dict[str, Any]:
    """A table of one checkout K7 of `project` with a manifest of
    `entries` (the location's two by default), viewed at `path`."""
    mf = _mf(_E2 if entries is None else entries)
    return _tables(
        checkouts=[_k("K7", project, manifest_json=kw.pop("manifest", mf), **kw)],
        checkout_views=[_v("K7", path, 1)],
    )


def _content_cases() -> list[Any]:  # noqa: PLR0915
    w = {"project": "P", "commit_id": "a" * 40, "arrival": 1, "fingerprint": None}
    two = _tables(
        checkouts=[
            _k("K7", "P", manifest_json=_mf(_E2)),
            _k("K8", "P", manifest_json=_mf(_E2)),
        ],
        checkout_views=[_v("K7", "/w/a", 1), _v("K8", "/w/b", 2)],
    )
    many = _tables(
        checkouts=[
            _k("K7", "S", manifest_json=_mf(_E2)),
            _k("K8", "P", manifest_json=_mf(_E2[:1])),
            _k("K9", "Q", manifest_json=_mf(_E2)),
        ],
        checkout_views=[_v("K7", "/w/a", 1), _v("K8", "/w/b", 2), _v("K9", "/w/c", 3)],
    )
    merged = _projects(_p("M", merged_into="P"))
    return [
        # The gates: a commit, a token, no manifest; an empty token is none.
        _content({"me": _MINE, "h": "h"}, tables=_one()),
        _content({"me": _MINE, "t": "T1"}, tables=_one()),
        _content({}, tables=_one()),
        _content({"me": _MINE, "t": ""}, tables=_one()),
        _content(tables=_one()),
        _content(tables=_tables()),
        # ENG-441: the repository's own file declares a boundary, and is
        # bound to a project yet or not.
        _content({"me": _MINE, "files": _WALL}, tables=_one()),
        _content({"me": _MINE, "files": _WALL}, tables=_one() | _WALLED),
        # Witnessed, directly and through a merged member.
        _content(tables=_one() | {"project_witnesses": [w]}),
        _content(
            tables=_one()
            | {"projects": merged, "project_witnesses": [w | {"project": "M"}]}
        ),
        _content(tables=_one() | {"project_witnesses": [w | {"commit_id": "short"}]}),
        # Tenants: another's project, and the tenant's own.
        _content(tables=_one() | {"projects": _projects(_p("T", tenant="away"))}),
        _content(
            tables=_one("T") | {"projects": _projects(_p("T", tenant="away"))},
            tenant="away",
        ),
        _content(
            tables=_one("P") | {"projects": _projects(_p("T", tenant="away"))},
            tenant="away",
        ),
        # A merged project's checkout counts for the project it is in.
        _content(tables=_one("M") | {"projects": merged}),
        _content(tables=_one("P") | {"projects": merged}),
        # A checkout on another machine, an unresolved one, no checkout.
        _content(tables=_one(machine="M2")),
        _content(tables=_one(kind="unresolved")),
        _content(tables=_one("Z")),
        # Live: the second checkout live, then the first (one read).
        _content(tables=two, states={"/w/b": "live"}),
        _content(tables=two, states={"/w/a": "live"}),
        _content(tables=two, states={"/w/a": "live_legacy", "/w/b": "replaced"}),
        # A view on another machine is newest: not live here.
        _content(
            tables=_one()
            | {"checkout_views": [_v("K7", "/w/o", 1), _v("K7", "/w/x", 2, "M2")]},
            states={"/w/o": "live", "/w/x": "live"},
        ),
        # No manifest on the first checkout; the second matches.
        _content(
            tables=two
            | {
                "checkouts": [
                    _k("K7", "P"),
                    _k("K8", "P", manifest_json=_mf(_E2)),
                ]
            }
        ),
        # The own-path stamp rule.
        _content(
            {"me": _MINE, "s": [_ST2]},
            tables=_one(path="/w/r/", stamps_json=[_ST]),
        ),
        _content(
            {"me": _MINE, "s": [_ST2, _ST]},
            tables=_one(path="/w/r", stamps_json=[_ST]),
        ),
        _content({"me": _MINE}, tables=_one(path="/w/r", stamps_json=[_ST])),
        _content({"me": _MINE, "s": [_ST2]}, tables=_one(path="/w/r")),
        _content(
            {"me": _MINE, "s": [_ST2]},
            tables=_one(path="/w/o", stamps_json=[_ST]),
        ),
        _content(
            {"me": _MINE, "s": [_ST2], "r": None, "cwd": "/w/r"},
            tables=_one(path="/w/r", stamps_json=[_ST]),
        ),
        _content(
            {"me": _MINE, "s": [_ST2], "r": "", "cwd": "/w/r"},
            tables=_one(path="/w/r", stamps_json=[_ST]),
        ),
        _content(
            {"me": _MINE, "s": [_ST2]},
            tables=_one(path="/w/o", stamps_json=[_ST])
            | {"checkout_views": [_v("K7", "/w/o", 1), _v("K7", "/w/r", 2, "M2")]},
        ),
        _content(
            {"me": _MINE, "s": [_ST2], "x": True},
            tables=_one(path="/w/r", stamps_json=[_ST, {"ticks": True}]),
        ),
        # The score: at the threshold (9 of 10, either side short), just
        # under (8 of 9, 10 of 11 with a file more), a size that differs,
        # and another folder name over the same files.
        _content({"me": ["r", _E]}, tables=_one(entries=_E[:9])),
        _content({"me": ["r", _E[:9]]}, tables=_one(entries=_E)),
        _content({"me": ["r", _E[:9]]}, tables=_one(entries=_E[:8])),
        _content({"me": ["r", _E]}, tables=_one(entries=[*_E, ["g", 1]])),
        _content({"me": ["r", _E]}, tables=_one(entries=[*_E[:9], ["f9", 10]])),
        _content(tables=_one(manifest=_mf(_E2, "s"))),
        # Both empty: equal names match, other names do not; one empty.
        _content({"me": ["r", []]}, tables=_one(entries=[])),
        _content({"me": ["r", []]}, tables=_one(manifest=_mf([], "s"))),
        _content({"me": ["r", []]}, tables=_one(entries=_E2)),
        _content(tables=_one(entries=[])),
        # Several matches, sorted; a lower score among them.
        _content(tables=many),
        # A store failure partway.
        _content(tables=many, fail=["rows", 3]),
        # Text past ASCII: a lone surrogate in the tenant, the manifest's
        # name and the view's path, gone and then live; a view at a path
        # past ASCII, live; the own-path rule at a root with a surrogate.
        _content(
            {"me": [_LONE[0], _E2]},
            tables=_one("T", manifest=_mf(_E2, _LONE[0]), path=_LONE[2])
            | {"projects": _projects(_p("T", tenant=_LONE[1]))},
            tenant=_LONE[1],
        ),
        _content(
            {"me": [_LONE[0], _E2]},
            tables=_one("T", manifest=_mf(_E2, _LONE[0]), path=_LONE[2])
            | {"projects": _projects(_p("T", tenant=_LONE[1]))},
            states={_LONE[2]: "live"},
            tenant=_LONE[1],
        ),
        _content(
            tables=_one(path="/w/\u00e9t\u00e9"), states={"/w/\u00e9t\u00e9": "live"}
        ),
        _content(
            {"me": _MINE, "s": [_ST2], "r": _LONE[3]},
            tables=_one(path=_LONE[3], stamps_json=[_ST]),
        ),
    ]


def _ask(**kw: Any) -> dict[str, Any]:
    base: dict[str, Any] = {
        "f": "ask",
        "tables": _tables(),
        "loc": {},
        "pids": ["Q", "P"],
        "witnesses": [["Q", ["R", "H", "D"]], ["P", ["C"]]],
        "reason": "one_witness",
        "evidence": "remote and history",
        "enclosing": ["E1"],
        "lines": ["l0"],
    }
    return base | kw


_FILE = [["F1", "proj", "/w/r", False, None]]


def _bound(pid: str) -> list[Any]:
    return [{"file_id": "F1", "project": pid, "evidence": "e"}]


def _ask_cases() -> list[Any]:
    merged = _projects(_p("M", merged_into="P"))
    return [
        _ask(),
        _ask(tenant="away"),
        _ask(pids=[], witnesses=[], reason="content_only", evidence=""),
        # The root file: bound elsewhere, bound to the new project, unbound.
        _ask(loc={"files": _FILE}, tables=_tables(project_files=_bound("Q"))),
        _ask(loc={"files": _FILE}, tables=_tables(project_files=_bound("P001"))),
        _ask(loc={"files": _FILE}),
        _ask(
            loc={"files": _FILE},
            tables=_tables(project_files=_bound("M"), projects=merged),
        ),
        _ask(
            loc={"kind": "folder", "files": [["F2", "fold", "/w", False, None]]},
            tables=_tables(project_files=[_bound("Q")[0] | {"file_id": "F2"}]),
        ),
        # An unknown candidate, merged candidates.
        _ask(pids=["Z"]),
        _ask(pids=["M", "Q"], tables=_tables(projects=merged)),
        # Tokens not written, and the signature's parts.
        _ask(loc={"ts": "failed: denied"}),
        _ask(loc={"ts": "skipped (read-only)", "g": None}),
        _ask(loc={"ts": "skipped", "g": "C:\\w\\r\\.git"}),
        _ask(
            loc={"h": "abc", "rk": ["k2", "k1"], "t": "T9", "files": _FILE},
            tables=_tables(project_files=_bound("Q")),
        ),
        _ask(loc={"w": "T8", "t": ""}),
        # The root: none, empty, with a trailing separator.
        _ask(loc={"r": None, "cwd": "/w/c"}),
        _ask(loc={"r": "", "cwd": "/w/c/"}),
        # An open first-sight question on the checkout id minted already.
        _ask(tables=_tables(proposals=[dict(_PROPOSAL, checkout="K001")])),
        _ask(
            tables=_tables(proposals=[dict(_PROPOSAL, checkout="K001", kind="legacy")])
        ),
        # Repeated codes and a witness the candidates do not name.
        _ask(witnesses=[["Q", ["R", "R", "C"]], ["X", []]], pids=["Q"]),
        # A project given twice: the mapping keeps its first place and its
        # last codes.
        _ask(witnesses=[["Q", ["H"]], ["P", ["C"]], ["Q", ["D", "B", "R"]]]),
        # Lone surrogates in the reason, a candidate's name, a code, the
        # root and the root file's name.
        _ask(
            reason="one_\ud800",
            witnesses=[["Q", ["R", "\udc00"]]],
            pids=["Q"],
            loc={"r": _LONE[3], "files": [["F1", "\ud83d", _LONE[3], False, None]]},
            tables=_tables(projects=[_p("P"), _p("Q", name="\ud800x"), _p("S")]),
        ),
        # Store failures: the proposal's put, its log row.
        _ask(fail=["put", 4]),
        _ask(fail=["record", 3]),
    ]


def _new(**kw: Any) -> dict[str, Any]:
    base: dict[str, Any] = {
        "f": "new",
        "tables": _tables(),
        "loc": {},
        "enclosing": ["E1"],
        "lines": ["l0"],
    }
    return base | kw


def _new_cases() -> list[Any]:
    merged = _projects(_p("M", merged_into="P"))

    def seen(*ks: Any, views: Any = None, projects: Any = None) -> dict[str, Any]:
        vs = views or [_v(k["id"], "/w/r", i + 1) for i, k in enumerate(ks)]
        return _tables(
            checkouts=list(ks), checkout_views=vs, projects=projects or _projects()
        )

    return [
        _new(),
        _new(tenant="away"),
        _new(tables=seen(_k("K7", "Q"))),
        _new(tables=seen(_k("K7", "Q"), _k("K8", "S"))),
        _new(tables=seen(_k("K7", "Q"), _k("K8", "S")), apart=["Q"]),
        _new(tables=seen(_k("K7", "M"), projects=merged), apart=["Q", "M"]),
        _new(tables=seen(_k("K7", "Q"), _k("K8", "S", kind="unresolved"))),
        _new(tables=seen(_k("K8", "S", kind="unresolved"))),
        _new(tables=seen(_k("K7", "M"), projects=merged)),
        _new(tables=seen(_k("K7", "Z"))),
        _new(tables=seen(views=[_v("K9", "/w/r", 1)])),
        _new(
            tables=seen(
                _k("K7", "Q"), views=[_v("K7", "/w/r", 1, "M2"), _v("K7", "/w/o", 2)]
            )
        ),
        _new(loc={"r": "/w/r/"}, tables=seen(_k("K7", "Q"))),
        _new(loc={"r": None, "cwd": "/w/r"}, tables=seen(_k("K7", "Q"))),
        _new(loc={"m": "M2"}, tables=seen(_k("K7", "Q"))),
        _new(loc={"files": _FILE}),
        _new(loc={"ts": "failed: denied"}, tables=seen(_k("K7", "Q"))),
        _new(loc={"ts": "skipped"}),
        _new(
            loc={"r": _LONE[3]},
            tables=seen(_k("K7", "Q"), views=[_v("K7", _LONE[3], 1)]),
        ),
        _new(fail=["rows", 1]),
        _new(fail=["record", 3], tables=seen(_k("K7", "Q"))),
    ]


def _name(loc: dict[str, Any]) -> dict[str, Any]:
    return {"f": "name", "tables": {}, "loc": loc}


#: The project file at /w, the root of a main working tree around /w/r.
_MAIN = [["F3", "main", "/w", False, None]]
_IN_MAIN = {"kind": "linked", "g": "/w/.git/worktrees/r", "mt": True}


def _name_cases() -> list[Any]:
    return [
        _name({"files": _FILE}),
        _name({"files": [["F1", "", "/w/r", False, None]]}),
        _name({"files": [["F1", "other", "/w/o", False, None]]}),
        _name({}),
        _name({"r": "/w/r/"}),
        _name({"r": None, "cwd": "/w/c"}),
        _name({"r": "", "cwd": "/w/c"}),
        _name({"r": "/"}),
        _name({"r": "C:\\w\\proj"}),
        _name({"kind": "folder", "files": [["F2", "fold", "/w", False, None]]}),
        _name({"kind": "folder", "files": [["F2", "", "/w/x", False, None]]}),
        _name({"kind": "folder", "r": "/w/r"}),
        # ENG-441: a linked worktree inside the main working tree, /w.
        _name(_IN_MAIN | {"files": _MAIN}),
        _name(_IN_MAIN | {"files": _FILE + _MAIN}),
        _name(_IN_MAIN | {"g": "/q/.git/worktrees/r", "files": _MAIN}),
        # Its `.git` is a bare repository: no main working tree.
        _name(_IN_MAIN | {"mt": False, "files": _MAIN}),
    ]


# -- the drawn calls --------------------------------------------------------------------


def _drawn(rng: _Lcg) -> dict[str, Any]:
    """One `_content_candidates` call drawn as the Rust test draws it."""
    pool = ["P1", "P2", "P3", "P4"]
    e5 = _E[:5]
    manifests = [None, _mf(_E), _mf(_E[:9]), _mf(e5), _mf([]), _mf([], "s")]
    stamps: list[Any] = [[], [_ST], [_ST2]]
    projects = []
    for p in pool:
        kw: dict[str, Any] = {"tenant": [None, None, "away"][rng.next(3)]}
        if p == "P4" and rng.next(2):
            kw["merged_into"] = "P1"
        projects.append(_p(p, **kw))
    witnesses = [
        {"project": p, "commit_id": "a" * 40, "arrival": i + 1, "fingerprint": None}
        for i, p in enumerate(pool)
        if rng.next(4) == 0
    ]
    checkouts: list[Any] = []
    views: list[Any] = []
    states: dict[str, str] = {}
    for n in range(rng.next(5)):
        kid = f"K{n + 1}"
        path = ["/w/r", "/w/o", f"/w/{kid}"][rng.next(3)]
        checkouts.append(
            _k(
                kid,
                pool[rng.next(4)],
                machine=["M1", "M1", "M2"][rng.next(3)],
                kind=["primary", "primary", "unresolved"][rng.next(3)],
                manifest_json=manifests[rng.next(6)],
                stamps_json=stamps[rng.next(3)],
            )
        )
        views.append(_v(kid, path, n + 1, ["M1", "M1", "M2"][rng.next(3)]))
        states[path] = ["gone", "live", "live_legacy"][rng.next(3)]
    loc: dict[str, Any] = {"s": stamps[rng.next(3)]}
    me = manifests[rng.next(6)]
    if me is not None:
        loc["me"] = [me["name"], me["entries"]]
    if rng.next(5) == 0:
        loc["h"] = "h"
    loc["t"] = [None, None, None, "", "T1"][rng.next(5)]
    return {
        "f": "content",
        "tables": {
            "projects": projects,
            "project_witnesses": witnesses,
            "checkouts": checkouts,
            "checkout_views": views,
        },
        "loc": loc,
        "states": states,
        "tenant": [None, None, "away"][rng.next(3)],
    }


def _digest_row() -> dict[str, Any]:
    rng = _Lcg(_SEED)
    answers = []
    for _ in range(_DRAWS):
        got = _run(_drawn(rng))
        answers.append([got["o"], got["calls"]])
    text = json.dumps(answers, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
    return {
        "f": "drawn",
        "seed": _SEED,
        "count": _DRAWS,
        "sha256": hashlib.sha256(text.encode()).hexdigest(),
    }


def generate() -> dict[str, bytes]:
    cases = [*_content_cases(), *_ask_cases(), *_new_cases(), *_name_cases()]
    rows = [_z(_run(c)) for c in cases]
    header = {"f": "header", "base": _bases()}
    return {"membership_ask.jsonl": jsonl([header, *rows, _digest_row()])}
