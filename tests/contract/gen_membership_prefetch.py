"""Fixtures: the declared folders read before a resolution's transaction
(``membership_prefetch.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership_folder.rs``. This pins
`prefetch_declared` and `_declared_todo` of `membership_resolve` over the
real `Membership` on the recording store of `gen_membership_folder`
(`gen_membership_sight._SightStub` with the ``proposal`` kind), the
case's ``project_file_bound`` rows as its membership log. The module's
`bounded_reads` is replaced by a recorder that notes each job's folder
and what it reads, checks the budget is `PROBE_BUDGET`, and answers the
case's scripted values (``["unanswered"]`` and ``["not_read"]`` spell
the reference's sentinels) or raises where the case says the batch
fails; `view_path` is replaced by a stub no case reaches, since the
recorder does not run the reads. ``beside`` is a stub that notes
``["beside"]`` in the store's calls and may raise. ``_DIR_PATHS`` is
``posixpath`` for every case, so no row follows the host.

A case holds ``f`` (``prefetch`` or ``todo``), ``tables``, ``log``,
``fail`` (``[method, n]``: the n-th store call of that method raises),
``locs`` (the locations, as `gen_membership_ladder` spells them),
``span`` (whether a `liveness_held` span is open), ``batch`` (whether
the store's write transaction is open), ``seed`` (spellings put in the
span first, by a call of `prefetch_declared` with no location and them
as ``kept``), ``kept`` (the witness exchange's earlier reads as pairs in
order, or None), ``reads`` (the scripted value of each job in order, or
``"raise"``) and ``beside`` (None, ``"ok"`` or ``"raise"``). A
``prefetch`` case records ``o`` (None or ``{"raised": [class, text]}``),
``jobs`` (each job's folder and what it reads, in order),
``spellings`` (the span's spellings after the call, sorted, read inside
the span), ``kept_after`` (``kept`` after, pairs in order) and ``calls``
(the store and ``beside`` calls in order). A ``todo`` case records ``o``,
the folders `_declared_todo` answers for its one location, sorted, with
the span holding ``seed``. Not gated: no file system is read, no text
follows the host or the release, and nothing nests deep. Paths outside
ASCII are written escaped and pin code-point order.
"""

from __future__ import annotations

import json
import posixpath
from typing import Any

from bettermemory import location_reads as lr
from bettermemory import membership as mm
from bettermemory import membership_records as mrec
from bettermemory import membership_resolve as mr
from bettermemory.location_git import PROBE_BUDGET

from ._common import jsonl
from .gen_membership_core import _now, _raised, _spelled
from .gen_membership_folder import _HERE, _Stub, _fk, _location, _projects
from .gen_membership_ladder import _bases, _v, _z
from .gen_membership_rows import enc

_SENTINELS = {"unanswered": lr.UNANSWERED, "not_read": lr.NOT_READ}

#: The names of `membership_resolve` each case replaces.
_SWAPPED = ("bounded_reads", "view_path")


class _BatchFailed(Exception):
    """What the scripted `bounded_reads` raises for a failing batch."""


class _BesideRaised(Exception):
    """What the stub `beside` raises."""


def _value(v: Any) -> Any:
    if isinstance(v, list) and len(v) == 1 and v[0] in _SENTINELS:
        return _SENTINELS[v[0]]
    return v


def _model(case: dict[str, Any]) -> tuple[Any, Any]:
    stub = _Stub(case.get("tables", {}), case.get("log", []))
    stub.fail = case.get("fail")
    stub.outer = bool(case.get("batch"))
    m = mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        liveness=lambda k, v: "gone",
        now=lambda: _now(["2026-03-04T05:06:07", 0]),
    )
    return m, stub


def _spellings(m: Any) -> list[list[str]]:
    live = m._live or {}
    return sorted([k[1], s] for k, s in live.items() if k[0] == mr._DECLARED)


def _prefetch(case: dict[str, Any], out: dict[str, Any]) -> None:
    m, stub = _model(case)
    jobs: list[list[Any]] = []
    reads = case.get("reads", [])

    def recorder(js: Any, budget: float, **kw: Any) -> list[Any]:
        assert budget == PROBE_BUDGET and not kw
        for path, what, _read in js:
            jobs.append([path, what])
        if reads == "raise":
            raise _BatchFailed("the batch failed")
        assert len(reads) == len(js)
        return [_value(v) for v in reads]

    def view_path(folder: str) -> str:
        raise AssertionError("the recorder runs no read")

    def beside() -> None:
        stub.log.append(["beside"])
        if case.get("beside") == "raise":
            raise _BesideRaised("beside")

    kept_in = case.get("kept")
    kept = None if kept_in is None else {d: s for d, s in kept_in}
    locs = [_location(s) for s in case["locs"]]
    saved = {n: vars(mr)[n] for n in _SWAPPED}
    saved_dirs = mrec._DIR_PATHS
    vars(mr).update(bounded_reads=recorder, view_path=view_path)
    mrec._DIR_PATHS = posixpath
    try:

        def call() -> None:
            if case.get("seed"):
                mr.prefetch_declared(m, [], kept=dict(case["seed"]))
            mr.prefetch_declared(
                m,
                locs,
                beside=None if case.get("beside") is None else beside,
                kept=kept,
            )

        try:
            if case.get("span"):
                with m.liveness_held():
                    try:
                        call()
                    finally:
                        out["spellings"] = _spellings(m)
            else:
                out["spellings"] = None
                call()
            out["o"] = None
        except Exception as e:  # noqa: BLE001
            out["o"] = _raised(e)
    finally:
        vars(mr).update(saved)
        mrec._DIR_PATHS = saved_dirs
    out["jobs"] = jobs
    out["kept_after"] = None if kept is None else [[d, s] for d, s in kept.items()]
    out["calls"] = enc(stub.log)


def _todo(case: dict[str, Any], out: dict[str, Any]) -> None:
    m, stub = _model(case)
    live: dict[tuple[object, ...], str] = {
        (mr._DECLARED, d): s for d, s in case.get("seed") or []
    }
    m._live = live
    saved = mrec._DIR_PATHS
    mrec._DIR_PATHS = posixpath
    try:
        out["o"] = sorted(mr._declared_todo(m, _location(case["locs"][0]), live))
    finally:
        mrec._DIR_PATHS = saved
    out["calls"] = enc(stub.log)


def _run(case: dict[str, Any]) -> dict[str, Any]:
    out = dict(case)
    out["tables"] = _spelled(case.get("tables", {}))
    if case["f"] == "prefetch":
        _prefetch(case, out)
    else:
        _todo(case, out)
    return out


# -- the cases --------------------------------------------------------------------------


def _bound(*files: str) -> list[dict[str, Any]]:
    return [
        {"file_id": f, "project": "P1", "evidence": "declaration: init"} for f in files
    ]


def _case(f: str = "prefetch", **kw: Any) -> dict[str, Any]:
    tables = {"projects": _projects(), "project_files": _bound("F1")}
    for t in ("projects", "project_files", "checkouts", "checkout_views"):
        if t in kw:
            tables[t] = kw.pop(t)
    base = {"f": f, "tables": tables, "locs": [_HERE], "span": True}
    if f == "prefetch":
        base |= {
            "batch": False,
            "seed": None,
            "kept": None,
            "reads": [],
            "beside": "ok",
        }
    return base | kw


def _dirs(*dirs: str, file_id: str = "F1") -> list[list[Any]]:
    """The ``project_file_bound`` rows of declarations binding `file_id`
    in each of `dirs`, spelled compactly."""
    return [
        [
            "project_file_bound",
            json.dumps(
                {"file_id": file_id, "evidence": "declaration:", "dir": d},
                separators=(",", ":"),
            ),
        ]
        for d in dirs
    ]


def _at(**kw: Any) -> dict[str, Any]:
    return {**_HERE, **kw}


_ABC = _dirs("/w/c", "/w/a", "/w/b")


def _prefetch_cases() -> list[dict[str, Any]]:
    two = _at(r="/w/g", cwd="/w/g", files=[["F2", "gold", "/w/g", False, None]])
    return [
        # Outside a span nothing is read and `beside` runs.
        _case(span=False, log=_ABC, reads=["/x"]),
        _case(span=False, log=_ABC, kept=[["/w/a", "/r/a"]], beside=None),
        _case(span=False, log=_ABC, beside="raise"),
        # In the store's transaction nothing is read, `kept` not seeded.
        _case(batch=True, log=_ABC, kept=[["/w/a", "/r/a"]]),
        _case(batch=True, log=_ABC, beside="raise"),
        _case(batch=True, log=_ABC, beside=None),
        # Read in code-point order, each kept.
        _case(log=_ABC, reads=["/r/a", "/r/b", "/r/c"]),
        _case(log=_ABC, reads=["/r/a", "/r/b", "/r/c"], kept=[]),
        _case(log=_ABC, reads=["/r/a", "/r/b", "/r/c"], beside=None, kept=[]),
        _case(
            log=_dirs("/w/\U0001f600", "/w/\uffff", "/w/Z", "/w/a", "/w/\u00e9"),
            reads=["/1", "/2", "/3", "/4", "/5"],
            kept=[],
        ),
        # `kept`: its str values in the span, every folder it holds unread.
        _case(
            log=_ABC,
            kept=[["/w/b", "/r/b"], ["/w/c", None], ["/w/z", "/r/z"]],
            reads=["/r/a"],
        ),
        _case(log=_ABC, kept=[["/w/a", "/r/a"], ["/w/b", None], ["/w/c", "/w/f"]]),
        _case(
            log=_ABC,
            kept=[["/w/a", "/r/a"], ["/w/b", None], ["/w/c", "/w/f"]],
            beside="raise",
        ),
        # Where `_declared_todo` names none, `beside` runs alone.
        _case(log=_ABC, locs=[_at(files=[])]),
        _case(log=_ABC, locs=[_at(st="indeterminate")]),
        _case(log=_ABC, project_files=[]),
        _case(
            log=_ABC,
            checkouts=[_fk("K5")],
            checkout_views=[_v("K5", "/w/other", 1)],
        ),
        _case(log=_dirs("/w/f/./", "/w/f", "/w/f/")),
        _case(log=_dirs("/w/f/./", "/w/a"), reads=["/r/a"]),
        _case(log=_ABC, seed=[["/w/a", "/r/a"], ["/w/c", "/r/c"]], reads=["/r/b"]),
        _case(log=_ABC, seed=[["/w/a", "/r/a"]], kept=[["/w/b", None]], reads=["/r/c"]),
        _case(log=_ABC, fail=["log", 1]),
        _case(log=_ABC, fail=["rows", 1]),
        _case(log=_ABC, fail=["rows", 2]),
        # Two locations: their folders read once each, in order.
        _case(
            log=[*_ABC, *_dirs("/w/b", "/w/d", "/w/f", file_id="F2")],
            project_files=_bound("F1", "F2"),
            locs=[_HERE, two],
            reads=["/r/a", "/r/b", "/r/c", "/r/d", "/r/f"],
            kept=[],
        ),
        _case(
            log=[*_ABC, *_dirs("/w/a", file_id="F2")],
            project_files=_bound("F1", "F2"),
            locs=[two, _HERE, two],
            reads=["/r/a", "/r/b", "/r/c"],
        ),
        # A failing batch keeps nothing; `beside`'s raise still passes.
        _case(log=_ABC, reads="raise", kept=[["/w/z", "/r/z"]]),
        _case(log=_ABC, reads="raise", beside="raise", kept=[]),
        _case(log=_ABC, reads="raise", beside=None, kept=[]),
        # Values that are not str: in `kept` as None, not in the span.
        _case(
            log=_dirs("/w/a", "/w/b", "/w/c", "/w/d", "/w/e", "/w/g"),
            reads=[["unanswered"], ["not_read"], None, 5, "", "/r/g"],
            kept=[],
        ),
        # `beside` raising: the reads kept first.
        _case(
            log=_ABC, reads=["/r/a", ["unanswered"], "/r/c"], beside="raise", kept=[]
        ),
        _case(log=_ABC, reads=["/r/a", "/r/b", "/r/c"], beside="raise"),
        # A location whose root is None compares its cwd.
        _case(
            log=_dirs("/w/f", "/w/r"), locs=[_at(r=None, cwd="/w/r")], reads=["/r/f"]
        ),
        _case(log=[], reads=[]),
    ]


def _todo_cases() -> list[dict[str, Any]]:
    def todo(**kw: Any) -> dict[str, Any]:
        return _case("todo", **kw)

    return [
        todo(log=_ABC),
        todo(log=_ABC, seed=[["/w/b", "/r/b"]]),
        todo(log=[*_ABC, *_dirs("/w/a")]),
        todo(log=_dirs("/w/f/", "/W/F", "/w/f/../f")),
        todo(log=_ABC, locs=[_at(files=[])]),
        todo(log=_ABC, locs=[_at(st="indeterminate")]),
        todo(log=_ABC, locs=[_at(st="outside")]),
        todo(log=_ABC, project_files=[]),
        todo(log=_ABC, checkouts=[_fk("K5")], checkout_views=[_v("K5", "/w/o", 1)]),
        todo(log=_ABC, fail=["rows", 1]),
        todo(log=_ABC, fail=["rows", 2]),
        todo(log=_ABC, fail=["log", 1]),
        todo(log=[["project_file_bound", "F1 {"], *_ABC]),
        todo(log=_dirs("/w/a", file_id="F2")),
    ]


def generate() -> dict[str, bytes]:
    rows = [_z(_run(c)) for c in [*_prefetch_cases(), *_todo_cases()]]
    header = {"f": "header", "base": _bases()}
    return {"membership_prefetch.jsonl": jsonl([header, *rows])}
