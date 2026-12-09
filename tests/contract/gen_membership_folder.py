"""Fixtures: a plain folder's resolution (``membership_folder.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership_folder.rs``. This pins
`_resolve_folder`, `_asked_folder`, `_declared_folder` and
`_declared_dirs` of `membership_resolve` over the real `Membership` on
the recording store of `gen_membership_sight` (`_SightStub`, whose
``membership_log`` filters the case's rows by kinds) with the
``proposal`` kind added, `_ask` and `_caller` replaced by the stubs of
`gen_membership_sight._rungs` (each witness's codes handed on sorted, as
the reference's own `_ask` and `_caller` sort them), `_by_object` by a
stub that logs ``["by_object"]`` and answers the case's checkout, read
from the case's tables without the store, and the liveness by a table
from a view's path to its state (``gone`` where the table names none).
``_DIR_PATHS`` is ``posixpath`` for every case, so no row follows the
host.

A case holds ``f`` (``resolve``, ``asked``, ``declared`` or ``dirs``),
``tables``, ``log`` (the membership log rows, each ``[kind, payload
text]``), ``fail`` (``[method, n]``: the n-th store call of that method
raises), ``loc`` (a location as `gen_membership_ladder` spells it, with
``mfe``, the manifest's entries), ``by`` (the checkout `_by_object`
answers), ``states``, ``live`` (None outside a liveness span, else the
spelling `prefetch_declared` kept for each declared folder),
``enclosing`` and ``tenant``; ``declared`` names ``pid``, and
``declared`` and ``dirs`` name ``file``. It records ``o`` (for
``resolve`` the whole `Resolution`: outcome, project, checkout, rule,
proposal, candidates, witnesses, chain, tenant, lines, rows,
remint_token; for ``asked`` the checkout's id or None; for ``declared``
a bool; for ``dirs`` the folders; or ``{"raised": [class, text]}``) and
``calls``: the store and stub calls in order. Not gated: every path and
name is ASCII, no file system is read, and nothing nests deep.
"""

from __future__ import annotations

import dataclasses
import json
import posixpath
from typing import Any

from bettermemory import membership as mm
from bettermemory import membership_records as mrec
from bettermemory import membership_resolve as mr
from bettermemory.membership_records import Manifest

from ._common import jsonl
from .gen_membership_core import _now, _raised, _spelled
from .gen_membership_ladder import _bases, _from_tables, _k, _loc, _p, _v, _z
from .gen_membership_rows import _PROPOSAL, enc
from .gen_membership_sight import _rungs, _SightStub

_KEY = ["1", "50", None]


class _Stub(_SightStub):
    """`_SightStub` with the ``proposal`` kind, keyed by id."""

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


def _sorted_rungs(m: Any) -> None:
    """The stub `_ask` and `_caller` given each witness's codes sorted."""
    ask, caller = m._ask, m._caller

    def sorted_ask(loc: Any, pids: Any, witnesses: Any, *rest: Any) -> Any:
        return ask(loc, pids, {p: sorted(c) for p, c in witnesses.items()}, *rest)

    def sorted_caller(*args: Any, witnesses: Any = None, **kw: Any) -> Any:
        if witnesses is not None:
            witnesses = {p: sorted(c) for p, c in witnesses.items()}
        return caller(*args, witnesses=witnesses, **kw)

    m._ask = sorted_ask
    m._caller = sorted_caller


def _location(spec: dict[str, Any]) -> Any:
    loc = _loc(spec)
    if "mfe" in spec:
        entries = tuple((str(p), int(n)) for p, n in spec["mfe"])
        loc = dataclasses.replace(loc, manifest=Manifest(spec["mf"], entries))
    return loc


def _resolution(res: Any) -> list[Any]:
    return [
        res.outcome,
        res.project,
        res.checkout,
        res.rule,
        res.proposal,
        list(res.candidates),
        [[p, list(c)] for p, c in res.witnesses.items()],
        list(res.chain),
        res.tenant,
        list(res.lines),
        list(res.rows),
        res.remint_token,
    ]


def _run(case: dict[str, Any]) -> dict[str, Any]:
    tables = case.get("tables", {})
    stub = _Stub(tables, case.get("log", []))
    stub.fail = case.get("fail")
    states = case.get("states", {})

    def liveness(k: Any, v: Any) -> str:
        return str(states.get(v.path, "gone"))

    m = mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        liveness=liveness,  # type: ignore[arg-type]
        now=lambda: _now(["2026-03-04T05:06:07", 0]),
    )
    _rungs(m, stub.log, case)
    _sorted_rungs(m)
    by = case.get("by")

    def by_object(loc: Any) -> Any:
        stub.log.append(["by_object"])
        return (None, "") if by is None else (_from_tables(tables, by), "birth")

    m._by_object = by_object  # type: ignore[method-assign]
    live = case.get("live")
    if live is not None:
        m._live = {(mr._DECLARED, f): s for f, s in live.items()}
    loc = _location(case.get("loc", {}))
    out = dict(case)
    out["tables"] = _spelled(tables)
    saved = mrec._DIR_PATHS
    mrec._DIR_PATHS = posixpath
    try:
        f = case["f"]
        if f == "resolve":
            res = mr._resolve_folder(
                m, loc, list(case.get("enclosing", [])), case.get("tenant")
            )
            out["o"] = enc(_resolution(res))
        elif f == "asked":
            k = mr._asked_folder(m, loc)
            out["o"] = None if k is None else k.id
        elif f == "declared":
            out["o"] = mr._declared_folder(m, case["file"], case["pid"], loc)
        else:
            out["o"] = mr._declared_dirs(m, case["file"])
    except Exception as e:  # noqa: BLE001
        out["o"] = _raised(e)
    finally:
        mrec._DIR_PATHS = saved
    out["calls"] = enc(stub.log)
    return out


# -- the cases --------------------------------------------------------------------------

#: The folder at /w/f with its project file F1 (named ``fold``).
_HERE = {
    "kind": "folder",
    "r": "/w/f",
    "cwd": "/w/f",
    "g": None,
    "o": _KEY,
    "files": [["F1", "fold", "/w/f", False, None]],
}


def _at(**kw: Any) -> dict[str, Any]:
    return {**_HERE, **kw}


def _fk(kid: str, project: str = "P1", **kw: Any) -> dict[str, Any]:
    """A folder checkout on M1 at another object."""
    base = {
        "kind": "folder",
        "git_dir": None,
        "object_device": "1",
        "object_inode": "77",
    }
    return _k(kid, project, **(base | kw))


def _bound(pid: str = "P1") -> list[dict[str, Any]]:
    return [{"file_id": "F1", "project": pid, "evidence": "first sight of x"}]


def _projects(*extra: dict[str, Any]) -> list[dict[str, Any]]:
    out = {p["id"]: p for p in [_p("P0", tenant="T0"), _p("P1", folder=1)]}
    for p in extra:
        out[p["id"]] = p
    return list(out.values())


def _case(f: str, **kw: Any) -> dict[str, Any]:
    tables = {"projects": _projects()}
    for t in ("projects", "project_files", "checkouts", "checkout_views", "proposals"):
        if t in kw:
            tables[t] = kw.pop(t)
    return {"f": f, "tables": tables, "loc": _HERE, **kw}


def _bound_case(**kw: Any) -> dict[str, Any]:
    return _case("resolve", project_files=_bound(), **kw)


_MF = [["a.txt", 3], ["b.txt", 4]]
_MANIFEST = {"name": "f", "entries": _MF}


def _rung_two_cases() -> list[dict[str, Any]]:
    k1 = [_fk("K1", object_inode="50")]
    v1 = [_v("K1", "/w/f", 1)]
    return [
        _case("resolve", loc=_at(files=[]), enclosing=["E1", "E2"], tenant="T"),
        _case("resolve", loc=_at(files=[], kind="primary")),
        _case("resolve", checkouts=k1, checkout_views=v1, by="K1"),
        _case(
            "resolve",
            checkouts=k1,
            checkout_views=v1,
            by="K1",
            loc=_at(mf="f", mfe=_MF),
            enclosing=["E1"],
            tenant="T",
        ),
        _case(
            "resolve",
            checkouts=[_fk("K1", object_inode="50", manifest_json=_MANIFEST)],
            checkout_views=v1,
            by="K1",
            loc=_at(mf="f", mfe=_MF),
        ),
        # A stored manifest is kept when the capture read none.
        _case(
            "resolve",
            checkouts=[_fk("K1", object_inode="50", manifest_json=_MANIFEST)],
            checkout_views=v1,
            by="K1",
        ),
        _case(
            "resolve",
            checkouts=[_fk("K1", object_inode="50", retired=1)],
            checkout_views=[_v("K1", "/w/old", 1)],
            by="K1",
        ),
        # A repository checkout rung two continued is not the folder's.
        _case(
            "resolve",
            checkouts=[_k("K2", "P1", object_device="1", object_inode="50")],
            checkout_views=[_v("K2", "/w/f", 1)],
            by="K2",
        ),
    ]


def _q(kid: str = "K1", **kw: Any) -> dict[str, Any]:
    sig: list[Any] = [None, [], "F1", None, False]
    return dict(_PROPOSAL, id="Q1", checkout=kid, signature_json=sig) | kw


def _asked_cases() -> list[dict[str, Any]]:
    k1 = _fk("K1", object_inode="50")
    v1 = _v("K1", "/w/f", 1)

    def asked(**kw: Any) -> dict[str, Any]:
        base = {
            "checkouts": [k1],
            "checkout_views": [v1],
            "proposals": [_q()],
        }
        return _case("asked", **(base | kw))

    return [
        asked(),
        asked(loc=_at(o=None)),
        asked(loc=_at(files=[])),
        asked(checkouts=[_fk("K1", object_inode="50", object_birth="5")]),
        asked(
            checkouts=[_fk("K1", object_inode="50", object_birth="5")],
            loc=_at(o=["1", "50", "5"]),
        ),
        asked(
            checkouts=[_fk("K1", object_inode="50", object_birth="5")],
            loc=_at(o=["1", "50", "6"]),
        ),
        asked(checkouts=[_fk("K1", object_inode="50", object_device=None)]),
        asked(checkouts=[_fk("K1", object_inode="50", kind="primary")]),
        asked(checkouts=[_fk("K1", object_inode="50", machine="M2")]),
        asked(checkout_views=[_v("K1", "/w/f", 1, "M2")]),
        asked(checkout_views=[_v("K1", "/w/g", 1)]),
        asked(checkout_views=[_v("K1", "/w/g", 1), _v("K1", "/w/f/", 2)]),
        asked(proposals=[_q(state="closed")]),
        asked(proposals=[_q(kind="duplicate_checkout")]),
        asked(proposals=[_q(signature_json=None)]),
        asked(proposals=[_q(signature_json=["h", [], "F1", None, False])]),
        asked(proposals=[_q(signature_json=[None, [], "F1", None, 0])]),
        asked(proposals=[_q(signature_json=[None, [], "F1", None, False, 1])]),
        asked(proposals=[_q(checkout="K9")]),
        asked(
            checkouts=[_fk("K0", object_inode="50"), k1],
            checkout_views=[_v("K0", "/w/f", 1), _v("K1", "/w/f", 2)],
            proposals=[_q("K0", state="closed"), _q("K1", id="Q2")],
        ),
        asked(
            checkouts=[_fk("K0", object_inode="50"), k1],
            checkout_views=[_v("K0", "/w/f", 1), _v("K1", "/w/f", 2)],
            proposals=[_q("K0"), _q("K1", id="Q2")],
        ),
        # The asked checkout found by resolve: touched and called.
        _case(
            "resolve",
            checkouts=[k1],
            checkout_views=[v1],
            proposals=[_q()],
            project_files=_bound(),
        ),
        _case(
            "resolve",
            checkouts=[k1],
            checkout_views=[v1],
            proposals=[_q(state="closed")],
            project_files=_bound(),
        ),
    ]


def _new_cases() -> list[dict[str, Any]]:
    return [
        _case("resolve"),
        _case("resolve", enclosing=["E1", "E2"], tenant="T"),
        _case(
            "resolve",
            loc=_at(files=[["F1", "", "/w/f", True, None]], r=None, cwd="/w/c"),
        ),
        _case("resolve", loc=_at(files=[["F1", "", "/w/f", False, None]], r="")),
        _case("resolve", fail=["put", 2]),
        _case("resolve", fail=["record", 1]),
    ]


def _decl(file_id: str = "F1", **kw: Any) -> list[Any]:
    payload = {
        "file_id": file_id,
        "project": "P1",
        "evidence": "declaration: init",
        "dir": "/w/f",
    } | kw
    return ["project_file_bound", json.dumps(payload)]


def _declared_cases() -> list[dict[str, Any]]:
    other = [_fk("K5")]
    other_v = [_v("K5", "/w/other", 1)]

    def declared(**kw: Any) -> dict[str, Any]:
        return _case("declared", file="F1", pid="P1", **kw)

    def dirs(**kw: Any) -> dict[str, Any]:
        return _case("dirs", file="F1", **kw)

    return [
        declared(log=[_decl()]),
        declared(log=[_decl(dir="/w/f/./")]),
        declared(log=[_decl(dir="/w/link")]),
        declared(log=[_decl(dir="/w/link")], live={"/w/link": "/w/f"}),
        declared(log=[_decl(dir="/w/link")], live={"/w/other": "/w/f"}),
        declared(log=[_decl(dir="/w/link")], live={"/w/link": "/w/x"}),
        declared(log=[_decl()], checkouts=other, checkout_views=other_v),
        declared(log=[_decl(dir="/W/F")]),
        declared(log=[_decl()], loc=_at(r=None, cwd="/w/f")),
        declared(log=[]),
        dirs(
            log=[
                _decl(dir="/a"),
                ["project_minted", '{"file_id": "F1", "dir": "/z"}'],
                _decl("F2", dir="/b"),
                _decl("F12", dir="/c"),
                _decl(dir="/d", evidence="first sight of x"),
                _decl(dir="/e", evidence=None),
                _decl(dir="/f", evidence=["declaration: x"]),
                _decl(dir="/g", evidence="Declaration: x"),
                _decl(dir="/j", evidence="declarations: x"),
                _decl(dir=5),
                _decl(dir=None),
                ["project_file_bound", '["F1", "/h"]'],
                ["project_file_bound", '"F1"'],
                _decl(dir="/i"),
            ]
        ),
        dirs(log=[["project_file_bound", "F2 {"], _decl(dir="/a")]),
        dirs(log=[_decl(dir="/a"), ["project_file_bound", "F1 {"], _decl(dir="/b")]),
        dirs(log=[["project_file_bound", '{"file_id": "F1", "dir": NaN}']]),
        dirs(
            log=[
                [
                    "project_file_bound",
                    '{"file_id": "F1", "file_id": "F2", "evidence": "declaration:", "dir": "/a"}',
                ]
            ]
        ),
        dirs(
            log=[
                [
                    "project_file_bound",
                    '{"file_id": "F2", "file_id": "F1", "evidence": "declaration:", "dir": "/a"}',
                ]
            ]
        ),
        dirs(
            log=[
                [
                    "project_file_bound",
                    '{"file_id": "F\\u0031", "evidence": "declaration:", "dir": "/a"}',
                ]
            ]
        ),
        _case("dirs", file="", log=[_decl(dir="/a"), ["project_file_bound", "nope"]]),
        # Through resolve: a declared part, its first sight its checkout.
        _bound_case(log=[_decl()], enclosing=["E1"], tenant=None),
        _bound_case(
            log=[_decl(dir="/w/link")], live={"/w/link": "/w/f"}, enclosing=["E1"]
        ),
        _bound_case(log=[["project_file_bound", "F1 {"]]),
        # A failure of the log read is raised, not taken for no folders.
        _bound_case(fail=["log", 1]),
        declared(log=[_decl()], fail=["log", 1]),
    ]


def _codes_cases() -> list[dict[str, Any]]:
    mf = {"name": "f", "entries": _MF}
    near = {"name": "f", "entries": [*_MF, ["c.txt", 5]]}
    far = {"name": "f", "entries": [["a.txt", 3]]}
    nine = [[f"{i}.txt", i] for i in range(9)]
    edge = {"name": "f", "entries": [*nine, ["x", 1]]}
    here = _at(mf="f", mfe=_MF)
    gone = [_v("K3", "/w/f", 1)]
    return [
        # F alone: the one-witness question.
        _bound_case(checkouts=[_fk("K3")], checkout_views=[_v("K3", "/w/x", 1)]),
        _bound_case(),
        # F and C: joined.
        _bound_case(
            checkouts=[_fk("K3", manifest_json=mf)],
            checkout_views=[_v("K3", "/w/x", 1)],
            loc=here,
            enclosing=["E1"],
        ),
        _bound_case(
            checkouts=[_fk("K3", manifest_json=near)],
            checkout_views=[_v("K3", "/w/x", 1)],
            loc=here,
        ),
        _bound_case(
            checkouts=[_fk("K3", manifest_json=far)],
            checkout_views=[_v("K3", "/w/x", 1)],
            loc=here,
        ),
        _bound_case(
            checkouts=[_fk("K3", manifest_json={"name": "g", "entries": _MF})],
            checkout_views=[_v("K3", "/w/x", 1)],
            loc=here,
        ),
        # C at exactly CONTENT_MATCH (nine of ten entries shared): joined.
        _bound_case(
            checkouts=[_fk("K3", manifest_json=edge)],
            checkout_views=[_v("K3", "/w/x", 1)],
            loc=_at(mf="f", mfe=nine),
        ),
        # C on a checkout of another machine, or not a folder, counts not.
        _bound_case(
            checkouts=[
                _fk("K3", manifest_json=mf, machine="M2"),
                _fk("K4", manifest_json=mf, kind="primary"),
            ],
            checkout_views=[_v("K3", "/w/x", 1), _v("K4", "/w/x", 2)],
            loc=here,
        ),
        # B with the same number: touched, no re-key.
        _bound_case(checkouts=[_fk("K3", object_inode="50")], checkout_views=gone),
        # B with another number: re-keyed.
        _bound_case(checkouts=[_fk("K3")], checkout_views=gone, enclosing=["E1"]),
        _bound_case(checkouts=[_fk("K3", object_device=None)], checkout_views=gone),
        # B at the root with the session in a folder below it.
        _bound_case(
            checkouts=[_fk("K3")], checkout_views=gone, loc=_at(cwd="/w/f/sub")
        ),
        _bound_case(
            checkouts=[_fk("K3")], checkout_views=gone, loc=_at(o=None, r=None)
        ),
        _bound_case(
            checkouts=[_fk("K3", object_birth="9")],
            checkout_views=gone,
            loc=_at(o=["2", "60", "8"]),
        ),
        # B and C: re-keyed on three.
        _bound_case(
            checkouts=[_fk("K3", manifest_json=mf)], checkout_views=gone, loc=here
        ),
        # The last B is the one re-keyed.
        _bound_case(
            checkouts=[_fk("K3"), _fk("K4", object_inode="78")],
            checkout_views=[_v("K3", "/w/f", 1), _v("K4", "/w/f", 2)],
        ),
        # A live view at the path is no B; a view of another machine at
        # the path is one.
        _bound_case(
            checkouts=[_fk("K3")],
            checkout_views=[_v("K3", "/w/f", 1)],
            states={"/w/f": "live"},
        ),
        _bound_case(
            checkouts=[_fk("K3")],
            checkout_views=[_v("K3", "/w/f", 1)],
            states={"/w/f": "live_legacy"},
        ),
        _bound_case(
            checkouts=[_fk("K3")],
            checkout_views=[_v("K3", "/w/f", 1, "M2"), _v("K3", "/w/y", 2)],
            states={"/w/y": "live"},
        ),
        _bound_case(
            checkouts=[_fk("K3")],
            checkout_views=[_v("K3", "/w/f", 1, "M2")],
        ),
        # A merged project's file: bound to the survivor.
        _case(
            "resolve",
            projects=_projects(_p("P9", merged_into="P1")),
            project_files=_bound("P9"),
            checkouts=[_fk("K3", "P9")],
            checkout_views=gone,
        ),
    ]


def _tenant_cases() -> list[dict[str, Any]]:
    gone = [_v("K3", "/w/f", 1)]

    def with_p1(caller: Any = None, **kw: Any) -> dict[str, Any]:
        p1 = _p("P1", folder=1, **kw)
        return _bound_case(
            projects=_projects(p1, _p("P2", merged_into="P0")),
            checkouts=[_fk("K3")],
            checkout_views=gone,
            tenant=caller,
        )

    return [
        with_p1(boundary=1, parent="P0", tenant="P1"),
        with_p1("T0", boundary=1, parent="P0", tenant="P1"),
        with_p1("T0", boundary=1, parent="P2", tenant="P1"),
        with_p1("P1", boundary=1, parent="P0", tenant="P1"),
        with_p1("P1", boundary=1, tenant="P1"),
        with_p1(None, boundary=1, tenant="P1"),
        with_p1(None, boundary=1, parent="", tenant="P1"),
        with_p1("T0", boundary=1, parent="", tenant="P1"),
        with_p1("T0", boundary=1, parent="P8", tenant="P1"),
        with_p1("X", tenant="X"),
        with_p1(None, tenant="X"),
        with_p1(None, parent="P0"),
        with_p1("X", parent="P0"),
    ]


def _cases() -> list[dict[str, Any]]:
    return [
        *_rung_two_cases(),
        *_asked_cases(),
        *_new_cases(),
        *_declared_cases(),
        *_codes_cases(),
        *_tenant_cases(),
    ]


def generate() -> dict[str, bytes]:
    rows = [_z(_run(c)) for c in _cases()]
    header = {"f": "header", "base": _bases()}
    return {"membership_folder.jsonl": jsonl([header, *rows])}
