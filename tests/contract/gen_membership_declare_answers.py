"""Fixtures: the answers a declaration gives, of `membership_declare`
(``membership_declare_answers.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership_declare/answers.rs``.
This pins `_settle_part_questions`, `_declare_below_root`,
`_declare_subproject`, `_answer_join` and `_answer_new` over the real
`Membership` on `_Answers`: the recording store `_Unresolved` of
`gen_membership_declare_unresolved` given the ``declared_remote`` kind,
keyed by its remote key, with a fixed clock, the model's session ``S1``
and a token writer that records the checkout it is given and answers a
token written. Every view reads as live, as the native double reads
it, so no row depends on the host's filesystem.

Each case holds ``f`` (``settle``, ``below``, ``sub``, ``join`` or
``new``), ``k`` (the checkout argument's id) and ``pr`` (the proposal's
id), both read before the calls are recorded, ``decl`` (the declaration's fields
past its action, ``action``, and principal ``user``; ``by`` is
``declaration:user``); and what it gave: ``o`` the answer (a project
id, or None for ``settle``) or ``{"raised": [class, text]}`` (the text
kept for KeyError, ValueError and the store's error: every ValueError a
case reaches is the model's own text, which the questions tool and the
command line show), ``calls`` the store calls in
order, ``rows`` the model's collected row numbers and ``w`` the token
writer's calls, each ``[checkout, project, token_status]``. Rows are
spelled against the header's ``k`` (``$k``) and ``p`` (``$p``) as in
``membership_declare_moves.jsonl``, and proposal rows against its ``q`` (``$q``,
an answered question).

A case of the stated difference D1 holds the corrected outcome under
``o``, ``calls`` and ``rows`` (computed here by `_d1_non_str_remote`
from the reference's run), ``difference`` its id, and ``reference`` the
reference's own ``o``, ``calls`` and ``rows``.

Not gated: every id and path is ASCII and is compared as spelled.
"""

from __future__ import annotations

import copy
from typing import Any

from bettermemory import membership as mm
from bettermemory import membership_declare as md
from bettermemory.membership_records import Declaration

from ._common import jsonl
from .gen_membership_core import StubError, _k, _now, _spelled
from .gen_membership_declare_moves import _p
from .gen_membership_declare_moves import _z as _zkp
from .gen_membership_declare_unresolved import _Unresolved, _v
from .gen_membership_rows import _CHECKOUT, _PROJECT, _PROPOSAL, enc

_BY = "declaration:user"

_STATED = {
    "D1": "a remote list holding an item that is not a str raises TypeError "
    "before any write; the reference sorts it after reading the project's "
    "remotes (TypeError for mixed items; for ints an int remote_key put, "
    "which the real store refuses with ValueError)",
}


#: The proposal row ``$q`` spells others against: an answered question
#: of K1 offering P3.
_QBASE = {
    **_PROPOSAL,
    "candidates_json": ["P3"],
    "state": "answered",
    "answered_by": _BY,
    "signature_json": None,
}


def _z(v: Any) -> Any:
    """`_z` of `gen_membership_declare_moves` (``$k`` and ``$p``), and a
    proposal row spelled ``{"$q": {column: value}}`` against `_QBASE`:
    the columns that differ, where the row has the base's columns in its
    order."""
    if isinstance(v, list):
        return [_z(x) for x in v]
    if not isinstance(v, dict):
        return v
    pairs = v.get("$d")
    if isinstance(pairs, list) and len(v) == 1:
        base = enc(_QBASE)["$d"]
        if [p[0] for p in pairs] == [p[0] for p in base]:
            was = dict((k, x) for k, x in base)
            return {"$q": {k: x for k, x in pairs if was[k] != x}}
        return _zkp(v)
    return {k: _z(x) for k, x in v.items()}


class _Answers(_Unresolved):
    """`_Unresolved` with the ``declared_remote`` kind, keyed by its
    remote key."""

    def put_membership(self, kind: str, row: Any, *, session: Any = None) -> Any:
        if kind != "declared_remote":
            return super().put_membership(kind, row, session=session)
        self._note("put", kind, dict(row), session)
        rows_ = self.tables.setdefault("declared_remotes", [])
        for i, r in enumerate(rows_):
            if r.get("remote_key") == row["remote_key"]:
                rows_[i] = dict(row)
                break
        else:
            rows_.append(dict(row))
        return self._written()


def _raised(e: BaseException) -> dict[str, Any]:
    """`gen_membership_core._raised`, with the ValueError's text kept."""
    kept = isinstance(e, (KeyError, ValueError, StubError))
    return {"raised": [type(e).__name__, str(e) if kept else None]}


def _q(qid: str, kind: str, evidence: Any, **kw: Any) -> dict[str, Any]:
    return {
        **_PROPOSAL,
        "id": qid,
        "checkout": "K1",
        "kind": kind,
        "candidates_json": ["P3"],
        "evidence_json": evidence,
        "signature_json": None,
        **kw,
    }


_SHALLOW = ["h", ["k"], None, "tok", True]

_PROJECTS = [
    _p("P1", name="app"),
    _p("P2", name="lib", parent="P1"),
    _p("P3", name="other"),
    _p("P5", name="org", boundary=1, tenant="P5"),
    _p("P4", name="svc", parent="P5", tenant="P5"),
    _p("P6", name="prov", provisional="indeterminate"),
    _p("P8", name="old", merged_into="P1"),
    _p("P9", name="was", merged_into="P3"),
    _p("P10", name="imported", provisional="import"),
    _p("P11", name="lib2", merged_into="P2"),
    _p("PB", name="walled", parent="P1", boundary=1, tenant="PB"),
    _p("PC", name="inner", parent="PB", tenant="PB"),
]

_CHECKOUTS = [
    _k("K1", "P1", remotes_json=["origin", "fork"]),
    _k("K2", "P3"),
    _k("K4", "P6"),
    _k("K5", "P2"),
    _k("K7", "P1", git_dir=None, kind="folder"),
    _k("K8", "P1"),
    _k("K9", "P1"),
    _k("K10", "P404"),
    _k("K11", "P2"),
    _k("K12", "P9"),
    _k("K13", "P11"),
]

_VIEWS = [
    _v("K1", "M1", "/w/r", 1),
    _v("K2", "M1", "/w/q", 2),
    _v("K4", "M1", "/w/p", 3),
    _v("K5", "M1", "/w/l", 4),
    _v("K7", "M1", "/w/f", 5),
    _v("K8", "M1", "/w/e", 6),
]

_FILES = [
    {"file_id": "F1", "project": "P2", "evidence": "e"},
    {"file_id": "F3", "project": "P3", "evidence": "e"},
    {"file_id": "FB", "project": "PB", "evidence": "e"},
    {"file_id": "F11", "project": "P11", "evidence": "e"},
    {"file_id": "FX", "project": "P404", "evidence": "e"},
]

_REMOTES = [{"project": "P1", "remote_key": "origin"}]

_DUP = "duplicate_checkout"
_RD = "remote_diverged"
_FS = "first_sight"
_SC = "subproject_contradiction"

_QUESTIONS = [
    _q("QL1", "legacy", {"unresolved_project": "P6", "unresolved_checkout": "K4"}),
    _q("QL2", "legacy", {"unresolved_project": ""}),
    _q("QL3", "legacy", {"path": "/w/r"}),
    _q("QI1", "import", {"imported_project": "P10"}),
    _q("QR1", _RD, {"new": ["b", "a", "origin", "a"]}, candidates_json=["P1"]),
    _q("QR2", _RD, {"new": "ab"}, candidates_json=["P1"]),
    _q("QR3", _RD, {"new": {"x": 1, "y": 2}}, candidates_json=["P1"]),
    _q("QR4", _RD, {"new": None}, candidates_json=["P1"]),
    _q("QR5", _RD, {"old": ["a"]}, candidates_json=["P1"]),
    _q("QR6", _RD, {"new": [1, "a"]}, candidates_json=["P1"]),
    _q("QR7", _RD, {"new": [2, 1]}, candidates_json=["P1"]),
    _q("QR8", _RD, {"new": [["a"]]}, candidates_json=["P1"]),
    _q("QR9", _RD, {"new": 5}, candidates_json=["P1"]),
    _q("QR10", _RD, {"new": True}, candidates_json=["P1"]),
    _q("QR11", _RD, {"new": [], "P3": ["R"]}, signature_json=_SHALLOW),
    _q("QR12", _RD, {"new": [None]}, candidates_json=["P8"]),
    _q("QS1", _SC, {"parent": "P2", "name": "part", "dir": "/w/r/sub"}),
    _q("QS2", _SC, {"dir": "/w/r/a/deep"}),
    _q("QS3", _SC, {"dir": None}),
    _q("QS4", _SC, {"parent": "P8", "name": "", "dir": 5}),
    _q("QS5", _SC, {"parent": "P404", "dir": "/w/r/x"}),
    _q("QS6", _SC, {"parent": "P5", "dir": ["a", "b"]}),
    _q("QS7", _SC, {}),
    _q("QF1", "file_contradiction", {"file": "F3"}),
    _q("QD1", _DUP, {"first": ""}),
    _q("QD2", _DUP, {"first": "K404"}),
    _q("QD3", _DUP, {"first": "K2"}),
    _q("QD4", _DUP, {"first": "K5"}),
    _q("QD5", _DUP, {"first": "K2"}, candidates_json=["P1"]),
    _q("QD6", _DUP, {}),
    _q("QD7", _DUP, {"first": 7}),
    _q("QD8", _DUP, {"first": None}, candidates_json=["P9"]),
    _q("QG1", _FS, {"P3": ["R"]}, signature_json=_SHALLOW),
    _q("QG2", _FS, {"P3": "R"}, signature_json=_SHALLOW),
    _q("QG3", _FS, {"P3": ["R", "H"]}, signature_json=_SHALLOW),
    _q("QG4", _FS, {"P3": ["R", "Hf"]}, signature_json=_SHALLOW),
    _q("QG5", _FS, {"P3": ["Hb", "R"]}, signature_json=_SHALLOW),
    _q("QG6", _FS, {"P3": ["F", "R"]}, signature_json=_SHALLOW),
    _q("QG7", _FS, {"P3": ["R"]}),
    _q("QG8", _FS, {"P3": ["R"]}, signature_json=[]),
    _q("QG9", _FS, {"P3": ["R"]}, signature_json=["h", None, 0]),
    _q("QG10", _FS, {"P3": ["R"]}, signature_json=["h", None, ""]),
    _q("QG11", _FS, {"P3": {"R": 1}}, signature_json=_SHALLOW),
    _q("QG12", _FS, {"P3": [1, "R", None]}, signature_json=_SHALLOW),
    _q("QG13", _FS, {"P3": [["R"]]}, signature_json=_SHALLOW),
    _q("QG14", _FS, {"P3": 5}, signature_json=_SHALLOW),
    _q("QG15", _FS, {"P3": 0}, signature_json=_SHALLOW),
    _q("QG16", _FS, {"P3": ["S"]}, signature_json=_SHALLOW),
    _q("QG17", _FS, {"P9": ["R"]}, signature_json=_SHALLOW, candidates_json=["P9"]),
    _q("QG18", _FS, {"P3": ["R"]}, signature_json=_SHALLOW, candidates_json=["P9"]),
    _q("QG19", _FS, {"P3": "RH"}, signature_json=_SHALLOW),
    _q("QG20", _FS, {"P3": ["R"]}, signature_json=["x", 1]),
    _q("QG21", _FS, {}, candidates_json=[]),
    _q("QG22", _FS, {"P1": ["R"]}, signature_json=_SHALLOW, candidates_json=["P8"]),
    _q("QG23", _FS, {"P3": ["R"]}, signature_json=_SHALLOW, state="answered"),
    _q("QG24", _FS, {"P3": ["R"]}, signature_json=_SHALLOW, checkout="K9"),
    _q("QN1", _FS, {}, checkout="K4"),
    # The part questions of K8.
    _q("QP1", _SC, {"file": 5}, checkout="K8"),
    _q("QP2", _SC, {"dir": "/w/e/a"}, checkout="K8"),
    _q("QP3", _SC, {"file": "F404"}, checkout="K8"),
    _q("QP4", _SC, {"file": "F1"}, checkout="K8"),
    _q("QP5", _SC, {"file": "F3"}, checkout="K8"),
    _q("QP6", _SC, {"file": "F1"}, checkout="K8", state="answered"),
    _q("QP7", _FS, {"file": "F1"}, checkout="K8"),
    _q("QP8", _SC, {"file": "F11"}, checkout="K8"),
    _q("QP9", _SC, {"file": "FB"}, checkout="K8"),
    _q("QP10", _SC, {"file": None}, checkout="K8"),
    _q("QP11", _SC, {"file": "F1"}, checkout="K11"),
    _q("QP12", _SC, {"file": "F1"}, checkout="K10"),
    _q("QD9", _DUP, {"first": "K12"}),
    _q("QD10", _DUP, {"first": "K13"}),
]

_WORLD: dict[str, list[dict[str, Any]]] = {
    "projects": _PROJECTS,
    "checkouts": _CHECKOUTS,
    "checkout_views": _VIEWS,
    "project_files": _FILES,
    "project_remotes": _REMOTES,
    "proposals": _QUESTIONS,
}


def _tables() -> dict[str, Any]:
    return copy.deepcopy(_WORLD)


def _call(m: mm.Membership, case: dict[str, Any], pr: Any, k: Any) -> Any:
    f = case["f"]
    fields = dict(case.get("decl", {}))
    action = fields.pop("action", "join")
    decl = Declaration(action, "user", **fields)
    if f == "settle":
        return md._settle_part_questions(m, k)
    if f == "below":
        return md._declare_below_root(m, decl, k, _BY)
    if f == "sub":
        return md._declare_subproject(m, decl, k, _BY)
    if f == "join":
        return md._answer_join(m, pr, k, decl, _BY)
    if f == "new":
        return md._answer_new(m, pr, k, decl, _BY)
    raise AssertionError(f)


def _d1_non_str_remote(stub: _Answers, rows: list[int]) -> tuple[Any, Any, Any]:
    """D1: the remotes' TypeError raised where the port converts them,
    before the project's remotes are read: the reference's calls up to
    that read, and the rows written before it."""
    calls: list[Any] = []
    for call in stub.log:
        if call[0] == "rows" and call[1] == "project_remotes":
            break
        calls.append(call)
    writes = sum(1 for c in calls if c[0] in ("put", "delete", "record"))
    return {"raised": ["TypeError", None]}, calls, rows[:writes]


def _run(case: dict[str, Any]) -> dict[str, Any]:
    stub = _Answers(_tables(), [], None)
    writes: list[Any] = []

    def writer(k: Any) -> Any:
        writes.append([k.id, k.project, k.token_status])
        return ("TOKNEW", "written")

    m = mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        token_writer=writer,
        liveness=lambda k, v: "live",
        now=lambda: _now(["2026-03-04T05:06:07", 0]),
        session="S1",
    )
    pr = m.proposal(case["pr"]) if "pr" in case else None
    k = m.checkout(case["k"])
    stub.log.clear()
    stub.calls.clear()
    out = dict(case)
    try:
        out["o"] = enc(_call(m, case, pr, k))
    except Exception as e:  # noqa: BLE001
        out["o"] = _raised(e)
    out["calls"] = enc(stub.log)
    out["rows"] = list(m._rows)
    out["w"] = writes
    if case.get("difference") == "D1":
        o, calls, rows = _d1_non_str_remote(stub, list(m._rows))
        out["reference"] = {"o": out["o"], "calls": out["calls"], "rows": out["rows"]}
        out["o"], out["calls"], out["rows"] = o, enc(calls), rows
    return _z(out)


def _c(f: str, k: str = "K1", **kw: Any) -> dict[str, Any]:
    return {"f": f, "k": k, **kw}


def _settle_cases() -> list[dict[str, Any]]:
    return [
        _c("settle", "K8"),
        _c("settle", "K1"),
        _c("settle", "K9"),
        _c("settle", "K5"),
        # The checkout's project is the part itself: still in its chain.
        _c("settle", "K11"),
        _c("settle", "K10"),
    ]


def _below_cases() -> list[dict[str, Any]]:
    rb = "init_rebind"
    d = "/w/r/sub"
    return [
        _c(
            "below",
            decl={"action": rb, "file_id": "FN", "replaced": "F1", "directory": d},
        ),
        _c("below", decl={"action": rb, "file_id": "FN", "replaced": "F1"}),
        _c(
            "below",
            decl={"action": rb, "file_id": "FN", "replaced": "FB", "directory": d},
        ),
        _c(
            "below",
            decl={
                "action": rb,
                "file_id": "FN",
                "replaced": "FB",
                "directory": d,
                "outer_tenant": "T9",
            },
        ),
        _c(
            "below",
            decl={
                "action": rb,
                "file_id": "FN",
                "replaced": "FB",
                "directory": d,
                "boundary": True,
            },
        ),
        _c(
            "below",
            decl={
                "action": rb,
                "file_id": "FN",
                "replaced": "F1",
                "directory": d,
                "boundary": True,
            },
        ),
        _c(
            "below",
            decl={"action": rb, "file_id": "FN", "replaced": "F11", "directory": d},
        ),
        _c(
            "below",
            decl={"action": rb, "file_id": "FN", "replaced": "F404", "directory": d},
        ),
        _c("below", decl={"action": rb, "file_id": "FN", "directory": d}),
        _c(
            "below",
            decl={"action": rb, "file_id": "FN", "replaced": "", "directory": d},
        ),
        _c(
            "below",
            decl={"action": "init", "file_id": "FN", "replaced": "F1", "directory": d},
        ),
        _c(
            "below",
            decl={
                "action": "init_new",
                "file_id": "FN",
                "replaced": "F1",
                "directory": d,
            },
        ),
        _c("below", decl={"action": rb, "replaced": "F1", "directory": d}),
        _c("below", decl={"action": "init", "replaced": "F1", "directory": d}),
        # A replaced file bound to a project that is no longer recorded.
        _c(
            "below",
            decl={"action": rb, "file_id": "FN", "replaced": "FX", "directory": d},
        ),
    ]


def _sub_cases() -> list[dict[str, Any]]:
    d = "/w/r/a/b"
    i = "init"
    return [
        _c("sub", decl={"action": i, "file_id": "FN", "directory": d}),
        _c("sub", decl={"action": "init_new", "file_id": "FN", "directory": d}),
        _c("sub", decl={"action": "init_rebind", "file_id": "FN", "directory": d}),
        _c("sub", decl={"action": "join", "file_id": "FN", "directory": d}),
        _c("sub", decl={"action": i, "file_id": "FN", "directory": d, "target": "P2"}),
        _c(
            "sub",
            decl={"action": i, "file_id": "FN", "directory": d, "target": "global"},
        ),
        _c(
            "sub", decl={"action": i, "file_id": "FN", "directory": d, "target": "P404"}
        ),
        _c("sub", decl={"action": i, "file_id": "FN", "directory": d, "target": "P8"}),
        _c("sub", decl={"action": i, "file_id": "FN", "directory": d, "target": "P11"}),
        _c("sub", decl={"action": i, "file_id": "FN", "directory": d, "target": ""}),
        _c("sub", decl={"action": i, "file_id": "FN", "directory": d, "target": "P4"}),
        _c("sub", decl={"action": i, "file_id": "FN", "directory": d, "target": "PB"}),
        _c("sub", decl={"action": i, "file_id": "FN", "directory": d, "name": "named"}),
        _c("sub", decl={"action": i, "file_id": "FN", "directory": d, "name": ""}),
        _c("sub", decl={"action": i, "file_id": "FN"}),
        _c("sub", decl={"action": i, "file_id": "FN", "directory": "/"}),
        _c("sub", decl={"action": i, "file_id": "FN", "directory": ""}),
        _c(
            "sub", decl={"action": i, "file_id": "FN", "directory": d, "boundary": True}
        ),
        _c("sub", "K7", decl={"action": i, "file_id": "FN", "directory": "/w/f/x"}),
        _c("sub", "K7", decl={"action": i, "file_id": "FN"}),
        _c("sub", "K9", decl={"action": i, "file_id": "FN"}),
        _c("sub", "K4", decl={"action": i, "file_id": "FN", "directory": d}),
        _c("sub", "K5", decl={"action": i, "file_id": "FN", "directory": d}),
        _c("sub", decl={"action": i, "directory": d}),
        _c("sub", decl={"action": i, "directory": d, "target": "P2"}),
        _c("sub", "K10", decl={"action": i, "file_id": "FN", "directory": d}),
        _c("sub", "K10", decl={"action": i, "file_id": "FN", "target": "P2"}),
    ]


def _join_cases() -> list[dict[str, Any]]:
    j = "join"
    out = [
        _c(j, pr="QL1"),
        _c(j, pr="QL1", decl={"target": "P3", "said": "yes"}),
        _c(j, pr="QL2"),
        _c(j, pr="QL3", decl={"said": "yes"}),
        _c(j, pr="QI1"),
        _c(j, pr="QI1", decl={"target": "P3"}),
        _c(j, pr="QR1"),
        _c(j, pr="QR1", decl={"target": "P8"}),
        _c(j, pr="QR1", decl={"target": "P3"}),
        _c(j, pr="QR2"),
        _c(j, pr="QR3"),
        _c(j, pr="QR4"),
        _c(j, pr="QR5"),
        _c(j, pr="QR6", difference="D1"),
        _c(j, pr="QR7", difference="D1"),
        _c(j, pr="QR12", difference="D1"),
        _c(j, pr="QR8"),
        _c(j, pr="QR9"),
        _c(j, pr="QR10"),
        _c(j, pr="QR6", decl={"target": "P3"}),
        _c(j, pr="QR11"),
        _c(j, pr="QS1"),
        _c(j, pr="QS1", decl={"target": "P2", "said": "it is"}),
        _c(j, pr="QF1"),
        _c(j, pr="QF1", decl={"target": "P1"}),
        _c(j, pr="QF1", decl={"target": "P2"}),
        _c(j, pr="QF1", decl={"target": "P404"}),
        _c(j, pr="QD1"),
        _c(j, pr="QD2"),
        _c(j, pr="QD3"),
        _c(j, pr="QD4"),
        _c(j, pr="QD5"),
        _c(j, pr="QD6"),
        _c(j, pr="QD7"),
        _c(j, pr="QD8"),
        _c(j, pr="QD3", decl={"target": "P2"}),
        _c(j, pr="QD9"),
        _c(j, pr="QD10", decl={"target": "P2"}),
        _c(j, pr="QD10"),
        _c(j, pr="QG21"),
        _c(j, pr="QG21", decl={"target": "P3"}),
        _c(j, pr="QG21", decl={"target": ""}),
        _c(j, pr="QG22"),
        _c(j, pr="QG23"),
        _c(j, pr="QG24", k="K9"),
        _c(j, pr="QG1", k="K2"),
    ]
    out += [_c(j, pr=f"QG{n}") for n in range(1, 21)]
    out += [_c(j, pr="QG1", decl={"said": "yes", "target": "P3"})]
    out += [_c(j, pr="QG1", decl={"target": "P9"})]
    return out


def _new_cases() -> list[dict[str, Any]]:
    n = "new"
    fid = {"file_id": "FN"}
    return [
        _c(n, pr="QL1"),
        _c(n, pr="QL1", decl={"name": "mine"}),
        _c(n, pr="QL2"),
        _c(n, pr="QL3", decl=fid),
        _c(n, pr="QI1"),
        _c(n, pr="QS1"),
        _c(n, pr="QS1", decl=fid),
        _c(n, pr="QS1", decl={**fid, "name": "given", "boundary": True}),
        _c(n, pr="QS1", decl={**fid, "name": ""}),
        _c(n, pr="QS2", decl=fid),
        _c(n, pr="QS3", decl=fid),
        _c(n, pr="QS4", decl=fid),
        _c(n, pr="QS5", decl=fid),
        _c(n, pr="QS6", decl=fid),
        _c(n, pr="QS7", decl=fid),
        _c(n, pr="QS7", decl={**fid, "directory": "/w/r/ignored"}),
        _c(n, pr="QR1"),
        _c(n, pr="QR1", decl={**fid, "name": "split", "directory": "/w/r"}),
        _c(n, pr="QR1", decl={**fid, "boundary": True}),
        _c(n, pr="QD3"),
        _c(n, pr="QD3", decl={"name": ""}),
        _c(n, pr="QD3", decl={**fid, "name": "dup"}),
        _c(n, pr="QF1"),
        _c(n, pr="QF1", decl={**fid, "directory": "/w/r"}),
        _c(n, pr="QG1", decl={**fid, "boundary": True}),
        _c(n, pr="QN1", k="K4"),
        _c(n, pr="QN1", k="K4", decl={**fid, "directory": "/w/p"}),
        # The file's boundary is written before the provisional flag is
        # cleared: the project is read anew before it is put.
        _c(n, pr="QN1", k="K4", decl={**fid, "boundary": True}),
        _c(n, pr="QG23"),
        _c(n, pr="QG1", k="K10"),
        _c(n, pr="QR1", k="K4", decl=fid),
        _c(n, pr="QD9", k="K12"),
    ]


def _cases() -> list[dict[str, Any]]:
    out = [
        *_settle_cases(),
        *_below_cases(),
        *_sub_cases(),
        *_join_cases(),
        *_new_cases(),
    ]
    return out


def generate() -> dict[str, bytes]:
    header = {
        "f": "header",
        "k": enc(_CHECKOUT),
        "p": enc(_PROJECT),
        "q": enc(_QBASE),
        "world": _z(_spelled(_WORLD)),
        "stated_differences": _STATED,
    }
    rows = [_run(c) for c in _cases()]
    return {"membership_declare_answers.jsonl": jsonl([header, *rows])}
