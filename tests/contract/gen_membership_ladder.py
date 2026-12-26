"""Fixtures: the ladder's plan and leaves (``membership_ladder.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership/ladder.rs``. This pins
`_liveness_plan`, `prefetch_liveness`, `_enclosing`, `_filed_tenant` and
`_folder_became_repository` of `membership_resolve` over the real
`Membership` on the recording store of `gen_membership_shared_heal`
(`_LogStub`), with `membership_alias.planned`, `_shared_remint` and the
liveness replaced by stubs that log each call.

A case holds ``f``, ``tables``, ``log`` (membership log rows), ``fail``
(``[method, n]``: the n-th store call of that method raises), ``loc`` (a
sighting: ``st`` state, ``m`` machine, ``cwd``, ``r`` root, ``kind``,
``g`` git directory, ``o``, ``c`` and ``ro`` the object, common and root
object keys ``[device, inode, birth]``, ``h`` head, ``t`` token, ``w``
token written, ``s`` stamps, ``x`` ticks, ``rk`` remote keys, ``mf`` a
manifest's name, ``files`` ``[id, name, dir, boundary, key]`` nearest
first) and the stubs' answers: ``remint`` (`_shared_remint`, logged as
``["remint", checkout, found]``) and ``planned`` (``also``, ``held`` as
``[checkout, branch or null]`` read from ``tables``, ``raise``; logged as
``["planned", projects sorted, checkout or null]``: the reference passes
a set, whose order follows the string hash). It records ``o`` and
``calls``, the store and stub calls in order.

`_checkouts_by_project` answers a dict built in the order of a set of
project ids; the generator orders it by project id, as the native build
reads it, so hash order never reaches a row. ``plan`` answers each pair
as ``[checkout, path, branch]``. ``prefetch`` takes ``pairs`` (``[checkout,
path, branch]`` read from ``tables``), ``live`` (null: no span open; else
the pairs already held, each ``[checkout, path, state]``), ``reader``
(``one``: the model is given the stub liveness; ``many``: the default
liveness with the stub batch reader) and ``states`` (per path a state,
``{"need": path}`` raising `NeedWitnesses` or ``{"raise": 1}``); it
answers ``live`` (``[checkout, token, machine, path, state]`` in the
map's order) and ``need`` (the joined question or null), and ``reads``
the stub's calls sorted (a pool reads them on its threads). A row of
the tables, the calls or an answer that has the columns of one of the
header's ``base`` rows is spelled ``{"$k": [base, {column: value}]}``
with the columns that differ. The drawn
row pins 1,000 plans drawn by `_Lcg` from ``seed``: ``count`` and the
SHA-256 of their answers and calls in order. Not gated: every path and
name is ASCII and no file system is read.
"""

from __future__ import annotations

import hashlib
import json
from typing import Any
from unittest import mock

from bettermemory import membership as mm
from bettermemory import membership_resolve as mr
from bettermemory.location_witness import NeedWitnesses
from bettermemory.membership_records import (
    InitStamp,
    _live_key,
    Manifest,
    ObjectKey,
    ProjectFileRef,
)
from bettermemory.membership_rows import _checkout_from, _checkout_row, _view_from

from ._common import jsonl
from .gen_membership_core import _now, _raised, _spelled
from .gen_membership_rows import _CHECKOUT, _PROJECT, _Lcg, enc
from .gen_membership_shared_heal import _LogStub

_D, _I = "16777220", "123"
_SEED = 20261206
_DRAWS = 1000


def _key(v: Any) -> Any:
    return None if v is None else ObjectKey(*v)


def _loc(spec: dict[str, Any]) -> Any:
    files = tuple(
        ProjectFileRef(f[0], f[1], f[2], f[2] + "/bettermemory.toml", f[3], _key(f[4]))
        for f in spec.get("files", [])
    )
    mf = spec.get("mf")
    return mm.Location(
        machine=spec.get("m", "M1"),
        cwd=spec.get("cwd", "/w/r"),
        state=spec.get("st", "repo"),
        root=spec.get("r", "/w/r"),
        kind=spec.get("kind", "primary"),
        git_dir=spec.get("g", "/w/r/.git"),
        object_key=_key(spec.get("o", [_D, _I, None])),
        common_object_key=_key(spec.get("c")),
        root_object_key=_key(spec.get("ro")),
        head=spec.get("h"),
        remote_keys=frozenset(spec.get("rk", [])),
        token=spec.get("t"),
        token_written=spec.get("w"),
        token_status="present",
        stamps=tuple(InitStamp(*s) for s in spec.get("s", [])),
        ticks=spec.get("x"),
        files=files,
        manifest=None if mf is None else Manifest(mf),
        main_tree=spec.get("mt", False),
    )


def _from_tables(tables: dict[str, Any], kid: str, branch: Any = None) -> Any:
    row = next(r for r in tables.get("checkouts", []) if r["id"] == kid)
    if branch is not None:
        row = dict(row, branch=branch)
    views = [
        _view_from(v) for v in tables.get("checkout_views", []) if v["checkout"] == kid
    ]
    return _checkout_from(row, views)


def _pair(tables: dict[str, Any], spec: list[Any]) -> Any:
    k = _from_tables(tables, spec[0], spec[2])
    return k, next(v for v in k.views if v.path == spec[1])


def _model(case: dict[str, Any], stub: Any) -> Any:
    kw: dict[str, Any] = {}
    states = case.get("states", {})
    reads: list[Any] = []

    def one(k: Any, v: Any) -> str:
        reads.append(["liveness", k.id, k.branch, v.path])
        got = states.get(v.path)
        if isinstance(got, dict) and "need" in got:
            raise NeedWitnesses({"views": [{"path": got["need"]}], "flag": k.id})
        if isinstance(got, dict):
            raise RuntimeError("unreadable")
        return str(got)

    if case.get("reader", "one") == "one":
        kw["liveness"] = one
    m = mm.Membership(stub, "M1", now=lambda: _now(["2026-03-04T05:06:07", 0]), **kw)
    if case.get("reader") == "many":

        def many(pairs: Any) -> list[Any]:
            reads.append(["many", [[k.id, k.branch, v.path] for k, v in pairs]])
            got = [states.get(v.path) for _k, v in pairs]
            return [g if isinstance(g, str) else None for g in got]

        m._liveness_many = many
    m._reads = reads  # type: ignore[attr-defined]
    by_project = m._checkouts_by_project

    def ordered(ids: Any, *, machine: Any = None) -> Any:
        return dict(sorted(by_project(ids, machine=machine).items()))

    m._checkouts_by_project = ordered  # type: ignore[method-assign,assignment]

    def shared(k: Any, loc: Any, found: Any) -> bool:
        stub.log.append(["remint", k.id, found])
        return bool(case.get("remint", False))

    m._shared_remint = shared  # type: ignore[method-assign]
    return m


def _planned_stub(case: dict[str, Any], stub: Any) -> Any:
    spec = case.get("planned", {})

    def planned(self: Any, projects: Any, loc: Any, k: Any = None) -> Any:
        stub.log.append(["planned", sorted(projects), None if k is None else k.id])
        if spec.get("raise"):
            raise RuntimeError("planned")
        held = [_from_tables(case["tables"], h[0], h[1]) for h in spec.get("held", [])]
        return set(spec.get("also", [])), held

    return planned


def _answer(m: Any, case: dict[str, Any]) -> Any:
    f = case["f"]
    loc = _loc(case.get("loc", {}))
    if f == "plan":
        return [[k.id, v.path, k.branch] for k, v in mr._liveness_plan(m, loc)]
    if f == "enclosing":
        chain, tenant, lines = mr._enclosing(m, loc)
        return [chain, tenant, lines]
    if f == "filed_tenant":
        return mr._filed_tenant(m, loc, case.get("tenant"))
    if f == "rekey":
        k = mr._folder_became_repository(m, loc)
        return None if k is None else _checkout_row(k)
    if f == "prefetch":
        live = case.get("live")
        if live is not None:
            m._live = {}
            for kid, path, state in live:
                k, v = _pair(case["tables"], [kid, path, None])
                m._live[_live_key(k, v)] = state
        pairs = [_pair(case["tables"], p) for p in case["pairs"]]
        need = None
        try:
            mr.prefetch_liveness(m, pairs)
        except NeedWitnesses as e:
            need = e.question
        held = [
            [key[0], key[4], key[8], key[9], state]
            for key, state in (m._live or {}).items()
        ]
        return {"live": held, "need": need}
    raise AssertionError(f)


def _run(case: dict[str, Any]) -> dict[str, Any]:
    stub = _LogStub(case.get("tables", {}), case.get("log", []))
    if case.get("fail") is not None:
        stub.fail = case["fail"]
    m = _model(case, stub)
    out = dict(case)
    out["tables"] = _spelled(case.get("tables", {}))
    with mock.patch.object(mr, "planned", _planned_stub(case, stub)):
        try:
            out["o"] = enc(_answer(m, case))
        except Exception as e:  # noqa: BLE001
            out["o"] = _raised(e)
    out["calls"] = enc(stub.log)
    if case["f"] == "prefetch":
        out["reads"] = enc(sorted(m._reads, key=repr))
    return out


# -- the tables -------------------------------------------------------------------------


def _k(kid: str, project: str = "P1", **kw: Any) -> dict[str, Any]:
    base = dict(
        _CHECKOUT,
        id=kid,
        project=project,
        object_birth=None,
        token=None,
        stamps_json=[],
        git_dir=None,
        last_head=None,
        branch=None,
        remotes_json=[],
    )
    return base | kw


def _v(kid: str, path: str, order: int, machine: str = "M1") -> dict[str, Any]:
    return {
        "checkout": kid,
        "machine": machine,
        "path": path,
        "first_seen": "t1",
        "last_seen": "t2",
        "seen_order": order,
    }


def _p(pid: str, **kw: Any) -> dict[str, Any]:
    return dict(_PROJECT, id=pid, name=pid.lower()) | kw


def _projects(*extra: dict[str, Any]) -> list[dict[str, Any]]:
    out = {p["id"]: p for p in [_p("P1"), _p("P2"), _p("P3")]}
    for p in extra:
        out[p["id"]] = p
    return list(out.values())


def _plan(tables: dict[str, Any], loc: dict[str, Any], **kw: Any) -> dict[str, Any]:
    tables = {"projects": _projects()} | tables
    return {"f": "plan", "tables": tables, "loc": loc} | kw


_BORN = [_D, _I, "1700000000.5"]
_KNOWN = _k("K1", object_birth="1700000000.5")


def _plan_cases() -> list[dict[str, Any]]:  # noqa: PLR0915
    lb = {"o": _BORN}
    views = [_v("K1", "/w/r", 1), _v("K1", "/w/old", 2), _v("K1", "/x", 3, "M2")]
    known = {"checkouts": [_KNOWN], "checkout_views": views}
    moved = {"checkouts": [_KNOWN], "checkout_views": views[1:]}
    common = {"c": ["9", "90", None], "o": ["9", "91", None]}
    store = {
        "checkouts": [
            _k("K1", common_device="9", common_inode="90"),
            _k("K2", object_device="9", object_inode="90"),
            _k("K3", "P2", common_device="9", common_inode="90", kind="unresolved"),
            _k("K4", "P2", machine="M2", common_device="9", common_inode="90"),
        ],
        "checkout_views": [
            _v("K1", "/a", 1),
            _v("K2", "/b", 2),
            _v("K2", "/a", 3),
            _v("K3", "/c", 4),
            _v("K4", "/d", 5, "M2"),
        ],
    }
    path_tabs = {
        "checkouts": [
            _k("K5", "P2", object_inode="7"),
            _k("K6", "P3", object_inode="8"),
        ],
        "checkout_views": [_v("K5", "/w/r", 1), _v("K6", "/w/r", 2), _v("K6", "/q", 3)],
    }
    tok_tabs = {
        "checkouts": [_k("K7", "P2", token="T1", object_inode="7")],
        "checkout_views": [_v("K7", "/t", 1)],
    }
    file_tabs = {
        "checkouts": [
            _k("K8", "P3", object_inode="7"),
            _k("K9", "P2", object_inode="8"),
        ],
        "checkout_views": [_v("K8", "/f", 1), _v("K9", "/g", 2)],
        "project_files": [{"file_id": "F1", "project": "P2", "evidence": "e"}],
        "projects": _projects(_p("P2", merged_into="P3")),
    }
    bare_tabs = {
        "checkouts": [
            _k("K1", "P1", object_inode="1"),
            _k("K2", "P2", object_inode="2"),
            _k("K3", "P3", object_inode="3"),
            _k("K4", "P3", object_inode="4", machine="M2"),
        ],
        "checkout_views": [
            _v("K1", "/p1", 1),
            _v("K2", "/p2", 2),
            _v("K3", "/p3", 3),
            _v("K3", "/p3b", 4, "M2"),
            _v("K4", "/p4", 5),
        ],
        "project_witnesses": [{"project": "P2", "commit_id": "a" * 40}],
    }
    bare = {"o": ["5", "50", None], "mf": "m", "r": "/w/s", "cwd": "/w/s"}
    asked_tabs = {
        "checkouts": [
            _k("K5", "P2", object_inode="7"),
            _k("K6", "P3", object_inode="8"),
        ],
        "checkout_views": [_v("K5", "/w/r", 1), _v("K6", "/k6", 2)],
        "proposals": [
            {
                "id": "Q1",
                "checkout": "K6",
                "kind": "legacy",
                "candidates_json": ["P2", "P9"],
                "evidence_json": {},
                "reason": "r",
                "line": "l",
                "state": "open",
                "answer": None,
                "answered_by": None,
                "signature_json": None,
                "opened": "t",
            }
        ],
    }
    # The proposal names P1 alone: K6 is asked only through a project
    # `planned` adds to the asked set.
    asked_p1 = dict(
        asked_tabs,
        proposals=[dict(asked_tabs["proposals"][0], candidates_json=["P1"])],
    )
    # A checkout known on M2, sighted on M2 while the model is on M1: the
    # path is tested against the sighting machine's views, the views added
    # are the model's.
    known_m2 = dict(known, checkouts=[dict(_KNOWN, machine="M2")])
    at_m2 = {
        "checkouts": [dict(_KNOWN, machine="M2")],
        "checkout_views": [_v("K1", "/w/r", 1, "M2"), _v("K1", "/w/old", 2)],
    }
    held = {"held": [["K6", None]], "also": ["P3"]}
    return [
        _plan(known, dict(lb, st="indeterminate")),
        _plan(known, lb),
        _plan(moved, lb),
        _plan(moved, dict(lb, r=None, cwd="/w/old/")),
        _plan(moved, dict(lb, r="", cwd="/w/old")),
        _plan(dict(moved, checkouts=[dict(_KNOWN, kind="unresolved")]), lb),
        _plan(known, lb, planned={"held": [["K1", "other"]]}),
        _plan(moved, lb, planned={"held": [["K1", "other"]]}),
        _plan(
            {
                **known,
                "checkouts": [_KNOWN, _k("K6", "P3")],
                "checkout_views": views + [_v("K6", "/k6", 9)],
            },
            lb,
            planned=held,
        ),
        _plan(moved, lb, planned={"raise": True}),
        _plan(store, common),
        _plan(store, dict(common, o=None)),
        _plan(store, dict(common, m="M2")),
        _plan(path_tabs, {"r": "/w/r/"}),
        _plan(path_tabs, {"r": "/w/r/"}, fail=["rows", 2]),
        _plan(tok_tabs, {"t": "T1", "o": None}),
        _plan(tok_tabs, {"t": "", "o": None}),
        _plan(file_tabs, {"files": [["F1", "n", "/w/r", False, None]]}),
        _plan(file_tabs, {"files": [["F1", "n", "/w/r/sub", False, None]]}),
        _plan(file_tabs, {"files": [["F9", "n", "/w/r", False, None]]}),
        _plan(
            file_tabs, {"files": [["F1", "n", "/w/r", False, None]], "kind": "folder"}
        ),
        _plan(bare_tabs, bare),
        _plan(bare_tabs, dict(bare, h="abc")),
        _plan(bare_tabs, dict(bare, t="T1")),
        _plan(bare_tabs, dict(bare, mf=None)),
        _plan(bare_tabs, dict(bare, m="M2")),
        _plan(asked_tabs, {"r": "/w/r"}),
        _plan(asked_tabs, {"r": "/w/r"}, planned=held),
        _plan(asked_tabs, {"r": "/w/r"}, planned={"also": ["P9"]}),
        _plan(asked_tabs, {"r": "/w/r"}, planned={"raise": True}),
        _plan(asked_tabs, {"r": "/w/r"}, fail=["rows", 4]),
        _plan(asked_p1, {"r": "/w/r"}),
        _plan(asked_p1, {"r": "/w/r"}, planned={"also": ["P1"]}),
        _plan(known_m2, dict(lb, m="M2")),
        _plan(at_m2, dict(lb, m="M2")),
        _plan({"checkouts": [_k("K1", stamps_json="oops")]}, lb),
    ]


# -- prefetch ---------------------------------------------------------------------------


def _pre(**kw: Any) -> dict[str, Any]:
    tables = {
        "checkouts": [
            _k("K1", token="T1"),
            _k("K2", token="T2"),
            _k("K3"),
        ],
        "checkout_views": [
            _v("K1", "/a", 1),
            _v("K1", "/b", 2),
            _v("K2", "/c", 3),
            _v("K3", "/d", 4),
        ],
    }
    base: dict[str, Any] = {
        "f": "prefetch",
        "tables": tables,
        "live": [],
        "pairs": [["K1", "/a", None], ["K1", "/b", None], ["K2", "/c", None]],
        "states": {"/a": "live", "/b": "gone", "/c": "moved", "/d": "live"},
    }
    return base | kw


def _prefetch_cases() -> list[dict[str, Any]]:
    need = {
        "/a": {"need": "/a"},
        "/b": "gone",
        "/c": {"need": "/c"},
        "/d": {"need": "/a"},
    }
    return [
        _pre(),
        _pre(live=None),
        _pre(pairs=[]),
        _pre(live=[["K1", "/a", "held"]]),
        _pre(live=[["K1", "/a", "x"], ["K1", "/b", "y"], ["K2", "/c", "z"]]),
        _pre(pairs=[["K1", "/a", "first"], ["K2", "/c", None], ["K1", "/a", "last"]]),
        _pre(pairs=[["K1", "/a", "first"], ["K1", "/a", "last"]], reader="many"),
        _pre(reader="many"),
        _pre(reader="many", states={"/a": "live", "/c": {"raise": 1}}),
        _pre(reader="many", live=None),
        _pre(states={"/a": {"raise": 1}, "/b": "gone", "/c": "moved"}),
        _pre(states=need),
        _pre(
            states=need,
            pairs=[
                ["K1", "/a", None],
                ["K1", "/b", None],
                ["K2", "/c", None],
                ["K3", "/d", None],
            ],
        ),
        _pre(states=need, live=[["K1", "/a", "held"]]),
    ]


# -- the enclosing folders --------------------------------------------------------------


def _enc(files: list[Any], **kw: Any) -> dict[str, Any]:
    tables = {"projects": _projects()} | kw.pop("tables", {})
    loc = {"files": files} | kw.pop("loc", {})
    return {"f": "enclosing", "tables": tables, "loc": loc} | kw


def _enclosing_cases() -> list[dict[str, Any]]:
    inner = ["F0", "n0", "/w/r", False, None]
    ws = ["F1", "ws", "/w", False, ["1", "10", None]]
    top = ["F2", "", "/", True, ["1", "2", "b"]]
    mid = ["F3", "mid", "/x/y", True, None]
    bound = {"project_files": [{"file_id": "F1", "project": "P2", "evidence": "e"}]}
    boundary = {
        "project_files": [{"file_id": "F1", "project": "P2", "evidence": "e"}],
        "projects": _projects(_p("P2", boundary=1, tenant="P2")),
    }
    merged = {
        "project_files": [{"file_id": "F1", "project": "P2", "evidence": "e"}],
        "projects": _projects(_p("P2", merged_into="P3"), _p("P3", boundary=1)),
    }
    # An import bound the file before it was here: what is in its folder goes
    # inside, and the binding says so.
    imported = {"file_id": "F1", "project": "P2", "evidence": "import from x"}
    used = {
        "checkouts": [_k("K1", "P1"), _k("K3", "P3")],
        "checkout_views": [_v("K1", "/w/r", 1), _v("K3", "/v/r", 1)],
    }
    walled = ["F1", "ws", "/w", True, ["1", "10", None]]
    return [
        *(
            _enc(
                [inner, file, *above],
                tables=used
                | {
                    "project_files": [imported],
                    "projects": _projects(
                        _p("P1", tenant=tenant),
                        _p("P2", boundary=wall, tenant="P2" if wall else None),
                    ),
                },
            )
            for file in (walled, ws)
            for wall in (1, 0)
            for above in ([], [top])
            for tenant in (None, "P7")
        ),
        _enc([]),
        _enc([inner]),
        _enc([inner, ws]),
        _enc([inner, ws, top]),
        _enc([inner, mid, top], loc={"r": "/x/y/z"}),
        _enc([inner, ws, top], tables=bound),
        _enc([inner, ws, top], tables=boundary),
        _enc([inner, ["F1", "ws", "/w", True, None]], tables=bound),
        _enc([inner, ws], tables=merged),
        _enc([inner, ws, top], loc={"r": None}),
        _enc([inner, ws, top], loc={"kind": "folder", "r": "/w/r"}),
        _enc([ws, top], loc={"kind": "folder", "r": "/w"}),
        _enc(
            [inner, ws, top],
            tables={
                "project_files": [{"file_id": "F2", "project": "P9", "evidence": "e"}]
            },
        ),
        _enc([inner, ws, top], fail=["put", 3]),
        _enc([inner, ws, top], fail=["next_id", 2]),
        _enc([inner, ["F4", "q\\uote", '/w/a"b', False, None]], loc={"r": '/w/a"b/r'}),
        *_main_tree_cases(),
    ]


def _main_tree_cases() -> list[dict[str, Any]]:
    """ENG-441: a linked worktree inside its repository's main working
    tree, /w/r. The file at that tree's root is bound to the main
    checkout's project where it is known, and left unbound where not; one
    below it is passed over, bound or not; one above it is read as any
    other is."""
    own = ["F0", "n0", "/w/r/wt/x", False, None]
    main = ["F5", "app", "/w/r", True, ["1", "11", None]]
    part = ["F6", "part", "/w/r/wt", False, None]
    walled = ["F6", "part", "/w/r/wt", True, None]
    ws = ["F1", "ws", "/w", False, ["1", "10", None]]
    at = {
        "kind": "linked",
        "r": "/w/r/wt/x",
        "g": "/w/r/.git/worktrees/x",
        "c": ["5", "6", "b"],
        "mt": True,
    }
    bound = {"project_files": [{"file_id": "F5", "project": "P2", "evidence": "e"}]}
    both = {
        "project_files": [
            {"file_id": "F5", "project": "P2", "evidence": "e"},
            {"file_id": "F6", "project": "P3", "evidence": "e"},
        ]
    }

    def known(project: str = "P2", **kw: Any) -> dict[str, Any]:
        spec = {
            "object_device": "5",
            "object_inode": "6",
            "object_birth": "b",
            "common_device": "5",
            "common_inode": "6",
            "common_birth": "b",
        }
        return {
            "checkouts": [_k("K1", project, **(spec | kw))],
            "checkout_views": [_v("K1", "/w/r", 1)],
        }

    return [
        _enc([main], loc=at),
        _enc([own, part, main, ws], loc=at),
        _enc([part, main], loc=at, tables=bound),
        _enc([part, main], loc=at, tables=both),
        _enc([walled, main], loc=at, tables=both),
        # The main checkout known: proved by its birth time, and not.
        _enc([own, part, main, ws], loc=at, tables=known()),
        _enc([main], loc=at, tables=known(object_birth="z", common_birth="z")),
        _enc([main], loc=at, tables=known(object_birth=None, common_birth=None)),
        _enc([main], loc=at, tables=known(kind="linked")),
        _enc([main], loc=at, tables=known(retired=1)),
        _enc([main], loc=at, tables=known(machine="M2")),
        _enc([main], loc=at | {"c": None}, tables=known()),
        _enc(
            [main],
            loc=at,
            tables=known() | {"projects": _projects(_p("P2", provisional="Q9"))},
        ),
        _enc(
            [main],
            loc=at,
            tables=known("P2") | {"projects": _projects(_p("P2", merged_into="P3"))},
        ),
        # No main working tree is named: a git directory kept apart, a bare
        # repository's worktree, a git directory not under ``worktrees``,
        # and a `.git` that is itself a bare repository.
        _enc([main], loc=at | {"g": "/g/r.git/worktrees/x"}),
        _enc([main], loc=at | {"g": "/w/r/.git/modules/x"}),
        _enc([main], loc=at | {"g": None}),
        _enc([main], loc=at | {"mt": False}),
        # Another repository's worktree, and a primary, inside /w/r.
        _enc([main], loc=at | {"g": "/w/q/.git/worktrees/x"}),
        _enc([main], loc=at | {"kind": "primary", "g": "/w/r/wt/x/.git"}),
    ]


def _filed_cases() -> list[dict[str, Any]]:
    f = ["F1", "n", "/w/r", False, None]
    bound = [{"file_id": "F1", "project": "P2", "evidence": "e"}]
    boundary = _projects(_p("P2", boundary=1))
    base = {"f": "filed_tenant", "tenant": "P7"}
    return [
        dict(base, tables={"projects": boundary}, loc={"files": []}),
        dict(
            base,
            tables={"projects": boundary, "project_files": bound},
            loc={"files": [f]},
        ),
        dict(
            base,
            tables={"projects": _projects(), "project_files": bound},
            loc={"files": [f]},
        ),
        dict(base, tables={"projects": boundary}, loc={"files": [f]}),
        dict(
            base,
            tables={"projects": boundary, "project_files": bound},
            loc={"files": [f], "kind": "folder"},
        ),
        dict(
            base,
            tenant=None,
            tables={"projects": boundary, "project_files": bound},
            loc={"files": [["F1", "n", "/w/r/s", False, None]]},
        ),
        dict(
            base,
            tables={
                "projects": _projects(_p("P2", merged_into="P3"), _p("P3", boundary=1)),
                "project_files": bound,
            },
            loc={"files": [f]},
        ),
        dict(
            base,
            tables={
                "projects": [],
                "project_files": [{"file_id": "F1", "project": "P8", "evidence": "e"}],
            },
            loc={"files": [f]},
        ),
    ]


# -- the folder that became a repository ------------------------------------------------


def _rekey(**kw: Any) -> dict[str, Any]:
    folder = _k(
        "K1",
        kind="folder",
        object_device="1",
        object_inode="10",
        object_birth="5",
        git_dir=None,
        stamps_json=[],
    )
    tables = {
        "projects": _projects(),
        "project_files": [{"file_id": "F1", "project": "P1", "evidence": "e"}],
        "checkouts": [folder],
        "checkout_views": [_v("K1", "/w/r", 1)],
    }
    loc = {
        "files": [["F1", "n", "/w/r", False, None]],
        "ro": ["1", "10", "5"],
        "o": ["1", "77", "6"],
        "c": ["1", "77", "6"],
        "rk": ["b", "a", "C"],
        "s": [["description", 7, 9, 11, 13]],
        "x": True,
    }
    out: dict[str, Any] = {"f": "rekey", "tables": tables, "loc": loc}
    for key, v in kw.items():
        if key in ("projects", "project_files", "checkouts", "checkout_views"):
            tables[key] = v
        elif key == "at":
            out["loc"] = loc | v
        else:
            out[key] = v
    return out


def _rekey_cases() -> list[dict[str, Any]]:
    k = _rekey()["tables"]["checkouts"][0]
    return [
        _rekey(),
        _rekey(at={"files": []}),
        _rekey(at={"ro": None}),
        _rekey(at={"kind": "linked"}),
        _rekey(at={"kind": "folder"}),
        _rekey(project_files=[]),
        _rekey(checkouts=[]),
        _rekey(checkouts=[dict(k, kind="primary")]),
        _rekey(checkouts=[dict(k, object_birth="4")]),
        _rekey(checkouts=[dict(k, object_birth=None)]),
        _rekey(checkouts=[dict(k, object_birth="4"), dict(k, id="K2")]),
        _rekey(checkouts=[dict(k, project="P2"), dict(k, id="K2")]),
        _rekey(checkouts=[dict(k, machine="M2")]),
        _rekey(at={"o": ["1", "10", "6"]}),
        _rekey(at={"o": ["2", "10", None]}),
        _rekey(at={"o": None, "c": None}),
        _rekey(at={"m": "M2"}, checkouts=[dict(k, machine="M2")]),
        _rekey(
            projects=_projects(_p("P2", merged_into="P1")),
            checkouts=[dict(k, project="P2")],
        ),
        _rekey(
            projects=_projects(_p("P1", merged_into="P2")),
            checkouts=[dict(k, project="P2")],
        ),
        _rekey(fail=["put", 1]),
        _rekey(fail=["record", 1]),
    ]


# -- the drawn plans --------------------------------------------------------------------


def _drawn(rng: _Lcg) -> dict[str, Any]:
    """One plan drawn as the Rust test draws it."""
    keys = [["1", "10"], ["1", "11"], ["2", "10"]]
    paths = ["/w/a", "/w/b", "/w/b/", "/w/c"]
    checkouts: list[dict[str, Any]] = []
    views: list[dict[str, Any]] = []
    order = 0
    for i in range(1 + rng.next(5)):
        kid = f"K{i + 1}"
        ok = keys[rng.next(3)]
        ck = [None, *keys][rng.next(4)]
        checkouts.append(
            _k(
                kid,
                f"P{1 + rng.next(3)}",
                machine=["M1", "M1", "M2"][rng.next(3)],
                kind=["primary", "primary", "unresolved", "folder"][rng.next(4)],
                object_device=ok[0],
                object_inode=ok[1],
                object_birth=["b1", "b2"][rng.next(2)],
                common_device=None if ck is None else ck[0],
                common_inode=None if ck is None else ck[1],
                token=[None, "T1", "T2"][rng.next(3)],
            )
        )
        for _ in range(rng.next(3)):
            order += 1
            views.append(
                _v(kid, paths[rng.next(4)], order, ["M1", "M1", "M2"][rng.next(3)])
            )
    files = []
    if rng.next(2):
        files.append(
            {"file_id": "F1", "project": f"P{1 + rng.next(3)}", "evidence": "e"}
        )
    witnesses = [
        {"project": p, "commit_id": "a" * 40} for p in ("P1", "P2", "P3") if rng.next(2)
    ]
    root = paths[rng.next(4)]
    at = [None, *keys][rng.next(4)]
    common = [None, *keys][rng.next(4)]
    loc = {
        "r": root,
        "cwd": root,
        "o": None if at is None else [*at, "b1"],
        "c": None if common is None else [*common, None],
        "t": [None, "T1", "T2", ""][rng.next(4)],
        "h": [None, "h"][rng.next(2)],
        "mf": [None, "m"][rng.next(2)],
        "files": [["F1", "n", root, False, None]] if rng.next(2) else [],
    }
    tables = {
        "projects": _projects(),
        "checkouts": checkouts,
        "checkout_views": views,
        "project_files": files,
        "project_witnesses": witnesses,
    }
    return {"f": "plan", "tables": tables, "loc": loc}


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


def _bases() -> dict[str, Any]:
    return {
        "checkout": enc(_k("K1")),
        "view": enc(_v("K1", "/w/r", 1)),
        "project": enc(_p("P1")),
    }


def _z(v: Any) -> Any:
    """A row spelled ``{"$k": [base, {column: value}]}``: the header's
    base row of that name with the columns that differ, where the row has
    the base's columns in its order."""
    if isinstance(v, list):
        return [_z(x) for x in v]
    if not isinstance(v, dict):
        return v
    pairs = v.get("$d")
    if isinstance(pairs, list) and len(v) == 1:
        keys = [p[0] for p in pairs]
        for name, base in _bases().items():
            if keys == [p[0] for p in base["$d"]]:
                was = dict((k, x) for k, x in base["$d"])
                return {"$k": [name, {k: x for k, x in pairs if was[k] != x}]}
    return {k: _z(x) for k, x in v.items()}


def generate() -> dict[str, bytes]:
    cases = [
        *_plan_cases(),
        *_prefetch_cases(),
        *_enclosing_cases(),
        *_filed_cases(),
        *_rekey_cases(),
    ]
    rows = [_z(_run(c)) for c in cases]
    header = {"f": "header", "base": _bases()}
    return {"membership_ladder.jsonl": jsonl([header, *rows, _digest_row()])}
