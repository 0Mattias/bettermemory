"""Fixtures: the subprojects of the resolution ladder
(``membership_subproject.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership_subproject.rs``. This
pins `_subproject_line`, `_nested_answer` and `_subproject` of
`membership_resolve` and `Location.nested_files` of `membership_records`
over the real `Membership` on the recording store of
`gen_membership_folder` (`_SightStub` with the ``proposal`` kind), with a
fixed clock and the session ``S1``.

A case holds ``f`` (``sub``, ``answer``, ``line`` or ``nested``),
``tables``, ``fail`` (``[method, n]``: the n-th store call of that method
raises) and ``loc`` (a location as `gen_membership_ladder` spells it);
``sub`` names ``pid`` and runs `_subproject` for the checkout ``K1`` read
from the tables, ``log`` the rows of the membership log and ``filed`` the
project file ids by folder that the read of another folder answers; ``answer`` names ``dir`` and runs `_nested_answer` for
``K1``; ``line`` names ``file`` (an index into the location's files),
``ids`` (bound, base, parent) and ``q``. It records ``o`` (for ``sub``
``[parent, lines]``, for ``answer`` the answer, for ``line`` the line,
for ``nested`` the ids of the nested files in order, or ``{"raised":
[class, text]}``) and ``calls``: the store calls in order, the rows put
and recorded among them. Not gated: every path and name is ASCII, no
file system is read, and nothing nests deep.
"""

from __future__ import annotations

import json
from typing import Any
from unittest.mock import patch

from bettermemory import membership as mm
from bettermemory import membership_resolve as mr

from ._common import jsonl
from .gen_membership_core import _now, _raised, _spelled
from .gen_membership_folder import _Stub
from .gen_membership_ladder import _bases, _from_tables, _k, _loc, _p, _v
from .gen_membership_rows import _PROPOSAL, enc

_SUB = "subproject_contradiction"


def _run(case: dict[str, Any]) -> dict[str, Any]:
    tables = case.get("tables", {})
    stub = _Stub(tables, case.get("log", []))
    stub.fail = case.get("fail")
    m = mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        now=lambda: _now(["2026-03-04T05:06:07", 0]),
        session="S1",
    )
    loc = _loc(case.get("loc", {}))
    out = dict(case)
    out["tables"] = _spelled(tables)
    f = case["f"]
    try:
        if f == "sub":
            k = _from_tables(tables, "K1")
            with patch.object(mr, "_file_id_in", case.get("filed", {}).get):
                parent, lines = mr._subproject(m, loc, k, case["pid"])
            out["o"] = [parent, list(lines)]
        elif f == "answer":
            out["o"] = mr._nested_answer(m, "K1", case["dir"])
        elif f == "line":
            ref = loc.files[case["file"]]
            bound, base, parent = case["ids"]
            out["o"] = mr._subproject_line(m, ref, bound, base, parent)(case["q"])
        else:
            out["o"] = [x.id for x in loc.nested_files]
    except Exception as e:  # noqa: BLE001
        out["o"] = _raised(e)
    out["calls"] = enc(stub.log)
    return out


# -- the cases --------------------------------------------------------------------------


def _file(fid: str, name: str, d: str, boundary: bool = False) -> list[Any]:
    return [fid, name, d, boundary, None]


_ROOT = _file("F0", "r", "/w/r")
_A = _file("FA", "a", "/w/r/a")
_B = _file("FB", "b", "/w/r/a/b")
_C = _file("FC", "c", "/w/r/a/b/c")


def _at(*files: list[Any], **kw: Any) -> dict[str, Any]:
    """A primary checkout at /w/r with its files, nearest first."""
    return {"files": [*files, _ROOT], **kw}


def _projects(*extra: dict[str, Any]) -> list[dict[str, Any]]:
    out = {p["id"]: p for p in [_p("P1", tenant="T1"), _p("P2", parent="P1"), _p("P3")]}
    for p in extra:
        out[p["id"]] = p
    return list(out.values())


def _bind(fid: str, pid: str) -> dict[str, Any]:
    return {"file_id": fid, "project": pid, "evidence": "x"}


def _q(qid: str, d: Any = "/w/r/a", **kw: Any) -> dict[str, Any]:
    """An answered subproject question of K1 about ``d`` (no ``dir`` key
    where ``d`` is ``...``)."""
    evidence = {"file": "FA"} if d is ... else {"file": "FA", "dir": d}
    base = dict(
        _PROPOSAL,
        id=qid,
        kind=_SUB,
        candidates_json=["P3"],
        evidence_json=evidence,
        reason=_SUB,
        state="answered",
        answer="join:P3",
        answered_by="user",
        signature_json=None,
    )
    return base | kw


def _case(f: str, **kw: Any) -> dict[str, Any]:
    tables: dict[str, Any] = {"projects": _projects(), "checkouts": [_k("K1")]}
    for t in ("projects", "project_files", "proposals", "checkouts", "checkout_views"):
        if t in kw:
            tables[t] = kw.pop(t)
    return {"f": f, "tables": tables, "loc": _at(), **kw}


def _sub(*files: list[Any], **kw: Any) -> dict[str, Any]:
    loc = kw.pop("loc", _at(*files))
    return _case("sub", loc=loc, pid=kw.pop("pid", "P1"), **kw)


def _nested_cases() -> list[dict[str, Any]]:
    trap = _file("FT", "t", "/w/rr")
    above = _file("FW", "w", "/w")
    slash = _file("FS", "s", "/w/r/")
    dot = _file("FD", "d", "/w/r/./x")
    return [
        _case("nested", loc=_at()),
        _case("nested", loc=_at(_B, _A)),
        _case("nested", loc={"files": [_B, _A, _ROOT, above, trap, slash, dot]}),
        _case("nested", loc=_at(_B, _A, kind="folder")),
        _case("nested", loc=_at(_B, _A, r=None)),
        _case("nested", loc=_at(_B, _A, kind="linked")),
        _case("nested", loc=_at(_B, _A, kind=None)),
        _case("nested", loc=_at(_B, _A, r="")),
    ]


def _walk_cases() -> list[dict[str, Any]]:
    unnamed = _file("FA", "", "/w/r/a")
    boundary = _file("FA", "a", "/w/r/a", True)
    return [
        # Nothing nested, a folder, no root: nothing read.
        _sub(),
        _sub(loc=_at(_A, kind="folder")),
        _sub(loc=_at(_A, r=None)),
        # One unbound file, named and unnamed (the folder's basename).
        _sub(_A),
        _sub(unnamed),
        _sub(boundary),
        # Three nested files, each unbound: each the next one's parent.
        _sub(_C, _B, _A),
        # Bound inside the chain: flagged and the parent.
        _sub(_A, project_files=[_bind("FA", "P2")]),
        _sub(_B, _A, project_files=[_bind("FA", "P2")]),
        # Bound to the repository's own project.
        _sub(_A, project_files=[_bind("FA", "P1")]),
        # Bound outside: asked, and the walk stops.
        _sub(_B, _A, project_files=[_bind("FA", "P3")]),
        _sub(_C, _B, _A, project_files=[_bind("FA", "P2"), _bind("FB", "P3")]),
        # A question already open: none added; another kind or checkout.
        _sub(
            _B,
            _A,
            project_files=[_bind("FA", "P3")],
            proposals=[_q("Q001", state="open", answer=None, answered_by=None)],
        ),
        _sub(
            _A,
            project_files=[_bind("FA", "P3")],
            proposals=[
                _q("Q001", state="open", kind="first_sight", answer=None),
                _q("Q002", state="open", checkout="K9", answer=None),
            ],
        ),
        # An accepted answer equal to the binding, and one differing.
        _sub(_B, _A, project_files=[_bind("FA", "P3")], proposals=[_q("Q001")]),
        _sub(
            _B,
            _A,
            project_files=[_bind("FA", "P3"), _bind("FB", "P2")],
            proposals=[_q("Q001")],
        ),
        _sub(
            _A,
            project_files=[_bind("FA", "P3")],
            proposals=[_q("Q001", answer="join:P2")],
        ),
        # An answer with no binding: minted all the same.
        _sub(_A, proposals=[_q("Q001")]),
        # Q999 and Q1000: the longer id is the later, in either order.
        _sub(
            _A,
            project_files=[_bind("FA", "P3")],
            proposals=[_q("Q1000"), _q("Q999", answer="join:P2")],
        ),
        _sub(
            _A,
            project_files=[_bind("FA", "P3")],
            proposals=[_q("Q999", answer="join:P2"), _q("Q1000")],
        ),
        _sub(
            _A,
            project_files=[_bind("FA", "P3")],
            proposals=[_q("Q1000", answer="join:P2"), _q("Q999")],
        ),
        # Answers that do not count: another dir, no dir, a number, a
        # nested list, not answered, not a join, no answer.
        _sub(_A, project_files=[_bind("FA", "P3")], proposals=[_q("Q001", "/w/r/b")]),
        _sub(_A, project_files=[_bind("FA", "P3")], proposals=[_q("Q001", ...)]),
        _sub(_A, project_files=[_bind("FA", "P3")], proposals=[_q("Q001", 5)]),
        _sub(_A, project_files=[_bind("FA", "P3")], proposals=[_q("Q001", [1, [2]])]),
        _sub(_A, project_files=[_bind("FA", "P3")], proposals=[_q("Q001", None)]),
        _sub(
            _A,
            project_files=[_bind("FA", "P3")],
            proposals=[_q("Q001", state="dismissed")],
        ),
        _sub(
            _A, project_files=[_bind("FA", "P3")], proposals=[_q("Q001", answer="new")]
        ),
        _sub(
            _A, project_files=[_bind("FA", "P3")], proposals=[_q("Q001", answer=None)]
        ),
        # The dir compared as a path: a trailing slash is the same folder.
        _sub(_A, project_files=[_bind("FA", "P3")], proposals=[_q("Q001", "/w/r/a/")]),
        # Boundary flags: added, dropped.
        _sub(boundary, project_files=[_bind("FA", "P2")]),
        _sub(
            _A,
            projects=_projects(_p("P2", parent="P1", boundary=1, tenant="P2")),
            project_files=[_bind("FA", "P2")],
        ),
        # A merged binding: the survivor read.
        _sub(
            _A,
            projects=_projects(_p("P9", merged_into="P2")),
            project_files=[_bind("FA", "P9")],
        ),
        _sub(
            _A,
            projects=_projects(_p("P9", merged_into="P3")),
            project_files=[_bind("FA", "P9")],
            proposals=[_q("Q001", answer="join:P9")],
        ),
        # The minted part's tenant is the parent's (ENG-281).
        _sub(_A, projects=_projects(_p("P1", boundary=1, tenant="P1"))),
        _sub(_A, pid="P3"),
        # A pid that is the answer: no parent answered.
        _sub(_A, pid="P2", project_files=[_bind("FA", "P2")]),
        # Raises: an unknown pid, a binding to an unknown project, store
        # failures at each read and write.
        _sub(_A, pid="P8"),
        _sub(_A, project_files=[_bind("FA", "P77")]),
        _sub(_A, fail=["rows", 1]),
        _sub(_A, fail=["next_id", 1]),
        _sub(_A, fail=["put", 2]),
        _sub(_A, project_files=[_bind("FA", "P3")], fail=["rows", 4]),
        _sub(_A, project_files=[_bind("FA", "P3")], fail=["next_id", 1]),
    ]


def _copy_cases() -> list[dict[str, Any]]:
    """The file FA of the part P2, met at /w/r/a: a copy where the folder P2
    was bound in, read below this root, has it too (``filed``)."""

    def bound(at: str, folder: str, fid: str = "FA") -> list[str]:
        payload = {"file_id": fid, "project": "P2", "checkout": at, "dir": folder}
        return ["project_file_bound", json.dumps(payload)]

    def copy(n: str, **kw: Any) -> dict[str, Any]:
        base: dict[str, Any] = {
            "project_files": [_bind("FA", "P2")],
            "checkouts": [_k("K1"), _k("K2")],
            "checkout_views": [_v("K1", "/w/r", 1), _v("K2", "/two", 2)],
            "log": [bound("K1", "/w/r/api")],
            "filed": {"/w/r/api": "FA"},
        }
        return _sub(_A, n=n, **(base | kw))

    said = "nested file /w/r/a/bettermemory.toml in checkout K1"
    declared = "declaration:os:u: bettermemory project init in /w/r/a"
    asked = _q("Q001", state="open", answer=None, reason="copied_part")

    def one(copied: str, at: str, to: str = "P2", fid: str = "FA") -> dict[str, Any]:
        """The answer given at checkout K2: the two folders are one part."""
        evidence = {"copied_file": fid, "dir": copied, "original": at}
        answer = {"reason": "copied_part", "answer": "join:" + to}
        return _q("Q001", checkout="K2", evidence_json=evidence, **answer)

    return [
        copy("copied"),
        copy("copied-asked", proposals=[asked]),
        copy("copied-answered", proposals=[_q("Q001", answer="join:P2")]),
        copy("one-part", proposals=[one("/two/a", "/two/api")]),
        copy("one-part-deeper", proposals=[one("/two/x/a", "/two/x/api")]),
        copy("other-folders", proposals=[one("/two/b", "/two/api")]),
        copy("other-file", proposals=[one("/two/a", "/two/api", fid="FB")]),
        copy("other-part", proposals=[one("/two/a", "/two/api", to="P3")]),
        copy("copied-elsewhere", log=[bound("K2", "/two/api")]),
        copy("renamed", filed={}),
        copy("another-file-there", filed={"/w/r/api": "FB"}),
        copy("latest-binding", log=[bound("K1", "/w/r/api"), bound("K1", "/w/r/a")]),
        copy("bound-here", project_files=[_bind("FA", "P2") | {"evidence": said}]),
        copy(
            "declared-here", project_files=[_bind("FA", "P2") | {"evidence": declared}]
        ),
        copy("no-place", log=[bound("K1", "/w/r/api", "FB")]),
        copy("outside", log=[bound("K1", "/gone/api")]),
        copy("no-checkout", log=[bound("K9", "/w/r/api")]),
        copy("another-machine", loc=_at(_A, m="M2")),
    ]


def _answer_cases() -> list[dict[str, Any]]:
    return [
        _case("answer", dir="/w/r/a"),
        _case(
            "answer", dir="/w/r/a", proposals=[_q("Q001"), _q("Q002", answer="join:")]
        ),
        _case(
            "answer", dir="/w/r/a", proposals=[_q("Q002", answer="join:"), _q("Q001")]
        ),
        _case(
            "answer",
            dir="/w/r/a",
            proposals=[_q("Q1000"), _q("Q999", answer="join:P2")],
        ),
        _case(
            "answer", dir="/w/r/a", proposals=[_q("Q002"), _q("Q002", answer="join:P2")]
        ),
        _case("answer", dir="/w/r/a", proposals=[_q("Q001", checkout="K2")]),
        _case("answer", dir="/w/r/a", proposals=[_q("Q001", kind="first_sight")]),
        _case("answer", dir="/w/r/a", proposals=[_q("Q001", answer="joinP2")]),
        _case("answer", dir="5", proposals=[_q("Q001", 5)]),
        _case("answer", dir="None", proposals=[_q("Q001", None)]),
        _case("answer", dir="True", proposals=[_q("Q001", True)]),
        _case("answer", dir="1.5", proposals=[_q("Q001", 1.5)]),
        _case("answer", dir="[1, [2]]", proposals=[_q("Q001", [1, [2]])]),
        _case("answer", dir="{'a': 1}", proposals=[_q("Q001", {"a": 1})]),
        _case("answer", dir="", proposals=[_q("Q001", ...)]),
        _case("answer", dir="/w/r/a", proposals=[_q("Q001", "/w/r//a")]),
        _case("answer", dir="/w/r/a", fail=["rows", 1]),
    ]


def _line_cases() -> list[dict[str, Any]]:
    named = _projects(_p("P2", name="part", parent="P1"), _p("P3", name="other"))
    return [
        _case(
            "line",
            loc=_at(_A),
            file=0,
            ids=["P3", "P1", "P2"],
            q="Q001",
            projects=named,
        ),
        _case("line", loc=_at(_A), file=0, ids=["P3", "P1", "P1"], q="Q1000"),
        _case("line", loc=_at(_B, _A), file=0, ids=["P2", "P2", "P2"], q="Q12"),
        _case("line", loc=_at(_A), file=0, ids=["P8", "P1", "P1"], q="Q001"),
    ]


def _cases() -> list[dict[str, Any]]:
    return [
        *_nested_cases(),
        *_walk_cases(),
        *_copy_cases(),
        *_answer_cases(),
        *_line_cases(),
    ]


def _header_bases() -> dict[str, Any]:
    return {**_bases(), "proposal": enc(_q("Q001"))}


def _zz(v: Any) -> Any:
    """`gen_membership_ladder._z` with the answered question as a base
    too: a row spelled ``{"$k": [base, {column: value}]}``."""
    if isinstance(v, list):
        return [_zz(x) for x in v]
    if not isinstance(v, dict):
        return v
    pairs = v.get("$d")
    if isinstance(pairs, list) and len(v) == 1:
        keys = [p[0] for p in pairs]
        for name, base in _header_bases().items():
            if keys == [p[0] for p in base["$d"]]:
                was = dict((k, x) for k, x in base["$d"])
                return {"$k": [name, {k: x for k, x in pairs if was[k] != x}]}
    return {k: _zz(x) for k, x in v.items()}


def generate() -> dict[str, bytes]:
    rows = [_zz(_run(c)) for c in _cases()]
    header = {"f": "header", "base": _header_bases()}
    return {"membership_subproject.jsonl": jsonl([header, *rows])}
