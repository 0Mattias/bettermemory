"""Fixtures: the declaring functions of `membership_declare`
(``membership_declare_entry.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership_declare/declare.rs``.
This pins `declare` (with `_declared`, `_join_question`, `_question_of`
and `_declare` beneath it) over the real `Membership` on `_Answers` of
`gen_membership_declare_answers`, with a fixed clock, the model's
session ``S1``, a token writer that records the checkout it is given and
answers a token written, and every view read as live. The view a
declaration's directory is read as (`membership_declare.view_path`) is
replaced by a stub that records each path it is given and answers the
case's ``vp`` spelling, or the path as given.

The header holds the world: the projects, checkouts, views, files and
homes every case starts from, and under ``proposals`` the pool of
proposal rows a case may hold. Each case holds ``decl`` (the
declaration's fields past its principal ``user``), ``qs`` (the ids of
the pool's proposals the store holds, in that order), ``vp`` where the
view stub answers another spelling and ``nw`` where the token writer
writes none (it answers None, so the model keeps the checkout to
re-mint); and what it gave: ``o`` the `Declared` (``action``,
``proposal``, ``project``, ``rows``, ``remint``) or
``{"raised": [class, text]}`` (the text kept for KeyError, ValueError
and the store's error), ``calls`` the store calls in order, ``rows`` the
model's collected row numbers, ``w`` the token writer's calls, each
``[checkout, project, token_status]``, and ``v`` the paths the view stub
was given. Rows are spelled against the header's ``k``, ``p`` and ``q``
as in ``membership_declare_answers.jsonl``.

Not gated: every id, path and action is ASCII and is compared as
spelled (the ``repr`` of an unknown action included).
"""

from __future__ import annotations

import copy
from typing import Any
from unittest import mock

from bettermemory import membership as mm
from bettermemory import membership_declare as md
from bettermemory.membership_records import Declaration

from ._common import jsonl
from .gen_membership_core import _k, _now, _spelled
from .gen_membership_declare_answers import _QBASE, _Answers, _raised, _z
from .gen_membership_declare_moves import _p
from .gen_membership_declare_unresolved import _h, _v
from .gen_membership_rows import _CHECKOUT, _PROJECT, _PROPOSAL, enc

_SC = "subproject_contradiction"
_FS = "first_sight"
_FC = "file_contradiction"
_IM = "import"
_LG = "legacy"


def _left(project: str) -> dict[str, Any]:
    """The evidence of a question about records that name no folder."""
    return {"unresolved_project": project, "unresolved_checkout": None}


def _q(qid: str, kind: str, evidence: Any, checkout: str = "K1", **kw: Any) -> Any:
    return {
        **_PROPOSAL,
        "id": qid,
        "checkout": checkout,
        "kind": kind,
        "candidates_json": ["P3"],
        "evidence_json": evidence,
        "signature_json": None,
        **kw,
    }


_PROJECTS = [
    _p("P1", name="app"),
    _p("P2", name="lib", parent="P1"),
    _p("P3", name="other"),
    _p("P5", name="org"),
    _p("P4", name="svc", parent="P5"),
    _p("P6", name="prov", provisional="indeterminate"),
    _p("P8", name="old", merged_into="P1"),
    _p("P9", name="was", merged_into="P3"),
    _p("PB", name="inner part", parent="P1"),
]

_CHECKOUTS = [
    _k("K1", "P1", remotes_json=["origin"]),
    _k("K2", "P3"),
    _k("K3", "P6"),
    _k("K4", "P1"),
    _k("K5", "P2"),
    _k("K6", "P3"),
    _k("K7", "P1"),
    _k("K8", "PB"),
    _k("K9", "P5"),
]

_VIEWS = [
    _v("K1", "M1", "/w/r", 1),
    _v("K2", "M1", "/w/q", 2),
    _v("K3", "M1", "/w/p", 3),
    _v("K5", "M1", "/w/l", 4),
    _v("K6", "M1", "/w/s", 5),
    _v("K7", "M1", "/w/t", 6),
    _v("K8", "M1", "/w/b", 7),
    _v("K9", "M1", "/w/o", 8),
]

_FILES = [
    {"file_id": "F1", "project": "P2", "evidence": "e"},
    {"file_id": "F3", "project": "P3", "evidence": "e"},
    {"file_id": "FB", "project": "PB", "evidence": "e"},
]

_POOL = [
    # K1's checkout question, offering P3.
    _q("QA1", _FS, {}),
    # Part questions of K1: its folder, a folder spelled unnormalised,
    # no folder, a file bound inside K1's chain, a folder as a number.
    _q("QS1", _SC, {"file": "F9", "dir": "/w/r/sub", "parent": "P1", "name": "sub"}),
    _q("QS2", _SC, {"dir": "/w/r/./other/"}, candidates_json=["P2"]),
    _q("QS3", _SC, {}, candidates_json=[]),
    _q("QS4", _SC, {"file": "F1", "dir": "/w/r/lib"}, candidates_json=["P4"]),
    _q("QS5", _SC, {"dir": 5}, candidates_json=[]),
    # A second part question of QS1's folder, spelled with a final slash.
    _q("QS7", _SC, {"dir": "/w/r/sub/"}, candidates_json=[]),
    # Questions about another project: imported, merged since, not a text;
    # a gone folder's, one of no folder.
    _q("QM1", _IM, {"imported_project": "P9"}, candidates_json=[]),
    _q("QM2", _IM, {"imported_project": 5}, candidates_json=[]),
    _q("QM3", _IM, {"imported_project": "P5"}, candidates_json=["P8"]),
    _q("QL1", _LG, _left("P5"), candidates_json=["P1"]),
    _q("QL2", _LG, _left("P9"), candidates_json=["P1"]),
    # An answered question, and one of another checkout.
    _q("QX", _FS, {}, state="answered", answer="new", answered_by="declaration:x"),
    _q("QO", _FS, {}, checkout="K2", candidates_json=["P1"]),
    # K6's file contradictions and a checkout question.
    _q("QF1", _FC, {"file": "F3"}, checkout="K6", candidates_json=["P1"]),
    _q("QF2", _FC, {"file": "FB"}, checkout="K6", candidates_json=["P1"]),
    _q("QA6", _FS, {}, checkout="K6", candidates_json=["P1"]),
    # K5's part question, its file bound inside K5's chain.
    _q("QS6", _SC, {"file": "F1"}, checkout="K5", candidates_json=["P1"]),
]

_WORLD: dict[str, list[dict[str, Any]]] = {
    "projects": _PROJECTS,
    "checkouts": _CHECKOUTS,
    "checkout_views": _VIEWS,
    "project_files": _FILES,
    "homes": [_h("R1", "P1"), _h("R2", "P8")],
}


def _tables(qs: list[str]) -> dict[str, Any]:
    out = copy.deepcopy(_WORLD)
    pool = {q["id"]: q for q in _POOL}
    out["proposals"] = [copy.deepcopy(pool[i]) for i in qs]
    return out


def _declared(d: Any) -> dict[str, Any]:
    return {
        "action": d.action,
        "proposal": d.proposal,
        "project": d.project,
        "rows": list(d.rows),
        "remint": d.remint_checkout,
    }


def _run(case: dict[str, Any]) -> dict[str, Any]:
    stub = _Answers(_tables(case["qs"]), [], None)
    writes: list[Any] = []
    viewed: list[str] = []

    def writer(k: Any) -> Any:
        writes.append([k.id, k.project, k.token_status])
        return None if case.get("nw") else ("TOKNEW", "written")

    def view(path: str) -> str:
        viewed.append(path)
        return str(case.get("vp", path))

    m = mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        token_writer=writer,
        liveness=lambda k, v: "live",
        now=lambda: _now(["2026-03-04T05:06:07", 0]),
        session="S1",
    )
    fields = dict(case["decl"])
    action = fields.pop("action")
    decl = Declaration(action, "user", **fields)
    out = dict(case)
    with mock.patch.object(md, "view_path", view):
        try:
            out["o"] = enc(_declared(m.declare(decl)))
        except Exception as e:  # noqa: BLE001
            out["o"] = _raised(e)
    out["calls"] = enc(stub.log)
    out["rows"] = list(m._rows)
    out["w"] = writes
    out["v"] = viewed
    return _z(out)


def _c(qs: list[str], **decl: Any) -> dict[str, Any]:
    decl.setdefault("checkout", "K1")
    if decl["checkout"] is None:
        del decl["checkout"]
    vp = decl.pop("vp", None)
    nw = decl.pop("nw", False)
    out: dict[str, Any] = {"decl": decl, "qs": qs}
    if nw:
        out["nw"] = True
    if vp is not None:
        out["vp"] = vp
    return out


def _join_cases() -> list[dict[str, Any]]:
    j = "join"
    a = ["QS1", "QA1"]
    return [
        # No target: the part question passed over, the checkout's taken.
        _c(a, action=j),
        _c(a, action=j, said="it is"),
        _c(["QS1"], action=j),
        _c([], action=j),
        # A target with nothing open: the checkout joined, the row written.
        _c([], action=j, target="P3"),
        _c([], action=j, target="P3", said="yes"),
        _c([], action=j, target="P1", checkout="K2"),
        _c([], action=j, target="P1"),
        _c([], action=j, target="P8"),
        _c(["QO"], action=j, target="P1", checkout="K2"),
        # A part question offering the target is answered first (ENG-295).
        _c(a, action=j, target="P3"),
        _c(["QA1", "QS1"], action=j, target="P3"),
        _c(["QA1", "QS2"], action=j, target="P2"),
        _c(["QA1", "QS2"], action=j, target="P2", said="lib"),
        # Merged candidates and targets.
        _c(["QA1"], action=j, target="P9"),
        _c(["QM3"], action=j, target="P1"),
        # The project a question is about: as a str, as a number, merged since.
        _c(["QS3", "QM1"], action=j, target="P3"),
        _c(["QM2", "QA1"], action=j, target="5"),
        _c(["QM2"], action=j, target="5"),
        _c(["QM3", "QA1"], action=j, target="P5"),
        # The match is not the fallback: a merged imported_project after a
        # number, and a part question offering a merged target.
        _c(["QM2", "QM1"], action=j, target="P3"),
        _c(["QS1", "QA1"], action=j, target="P9"),
        # A gone folder's records: named by their project, by the
        # checkout's, and not at all, which moves the checkout and the offer.
        _c(["QL1"], action=j, target="P5"),
        _c(["QL1"], action=j, target="P1", said="yes"),
        _c(["QL1"], action=j, target="P3"),
        _c(["QL1", "QA1"], action=j, target="P2"),
        _c(["QL2"], action=j, target="P3"),
        _c(["QM3"], action=j, target="P3"),
        # The checkout's own project answers nothing that does not offer it.
        _c(["QA1"], action=j, target="P1"),
        # No question offers the target: the first about the checkout, or none.
        _c(["QS1", "QA1"], action=j, target="P5"),
        _c(["QS1", "QS2"], action=j, target="P5"),
        _c(["QS4", "QA1"], action=j, target="P4"),
        # A part question left open, settled after the join.
        _c(["QS4"], action=j, target="P2"),
        # A proposal named: open, answered, unknown, of another checkout.
        _c(a, action=j, proposal="QA1"),
        _c(a, action=j, proposal="QA1", target="P5", said="yes"),
        _c(a, action=j, proposal="QS1", target="P2"),
        _c(["QX"], action=j, proposal="QX"),
        _c([], action=j, proposal="Q404"),
        _c(["QO", "QA1"], action=j, proposal="QO", target="P2"),
        # The checkout: unknown, none.
        _c([], action=j, target="P3", checkout="K404"),
        _c([], action=j, target="P3", checkout=None),
        _c(["QA1"], action=j, target="", checkout="K1"),
    ]


def _new_cases() -> list[dict[str, Any]]:
    n = "new"
    return [
        _c(["QS1", "QA1"], action=n),
        _c(["QS1"], action=n),
        _c(["QL1", "QM3"], action=n),
        _c(["QL1", "QA1"], action=n),
        _c(["QL1"], action=n, proposal="QL1"),
        _c([], action=n),
        _c([], action=n, name="mine"),
        # No token written: the checkout left to re-mint after the reply.
        _c([], action=n, nw=True),
        _c(["QS1"], action="init_new", file_id="FN", directory="/w/r", nw=True),
        _c([], action=n, name=""),
        _c([], action=n, checkout="K3"),
        _c(["QO"], action=n, checkout="K2"),
        _c(["QS1", "QA1"], action=n, proposal="QS1"),
        _c(["QS1", "QA1"], action=n, proposal="QS1", file_id="FN"),
        _c(["QX"], action=n, proposal="QX"),
        _c([], action=n, checkout=None),
        # A directory is read through the view, though new ignores it.
        _c([], action=n, directory="/w/r", vp="/w/r"),
    ]


def _init_cases() -> list[dict[str, Any]]:
    i, inew, rb = "init", "init_new", "init_rebind"
    fn = "FN"
    return [
        _c([], action=i, file_id=fn, directory="/w/r"),
        _c([], action=i, file_id=fn),
        _c([], action=i, file_id=fn, directory="/w/r"),
        _c([], action=i, file_id=fn, directory="/x/link", vp="/w/r/"),
        _c([], action=i, directory="/w/r"),
        _c([], action=i, file_id=fn, directory="/w/r/a/b"),
        _c([], action=i, file_id=fn, directory="/w/x"),
        _c([], action=i, file_id=fn, directory="/w/x", checkout="K4"),
        _c([], action=i, file_id=fn, checkout="K4"),
        _c(["QA1"], action=i, file_id=fn, proposal="QA1", directory="/w/r"),
        _c(["QX"], action=i, file_id=fn, proposal="QX"),
        _c(["QS6"], action=i, file_id=fn, checkout="K5"),
        _c(["QS4", "QA1"], action=i, file_id=fn, directory="/w/r"),
        # init --new at the root: part questions passed over.
        _c(["QS1", "QA1"], action=inew, file_id=fn, directory="/w/r"),
        _c(["QS1"], action=inew, file_id=fn, directory="/w/r"),
        _c(["QL1"], action=inew, file_id=fn, directory="/w/r"),
        _c(["QS1"], action=inew, file_id=fn, directory="/w/r", name="named"),
        _c([], action=inew, file_id=fn, directory="/w/r", checkout="K3"),
        # init --new below the root: only its own folder's part question.
        _c(["QA1", "QS2", "QS1"], action=inew, file_id=fn, directory="/w/r/sub"),
        _c(["QS2"], action=inew, file_id=fn, directory="/w/r/other"),
        _c(["QS2", "QS1"], action=inew, file_id=fn, directory="/w/r//other/"),
        _c(["QS1", "QA1"], action=inew, file_id=fn, directory="/w/r/zzz"),
        _c(["QS3", "QA1"], action=inew, file_id=fn, directory="/w/r/sub"),
        _c(["QS5"], action=inew, file_id=fn, directory="/w/r/5"),
        _c(["QS1"], action=inew, file_id=fn, directory="/link/sub", vp="/w/r/sub"),
        _c(["QS1", "QS2"], action=inew, directory="/w/r/sub"),
        # Two part questions of the folder: the first listed is answered.
        _c(["QS1", "QS7"], action=inew, file_id=fn, directory="/w/r/sub"),
        _c(["QS7", "QS1"], action=inew, file_id=fn, directory="/w/r/sub"),
        _c(["QS1"], action=inew, directory="/w/r"),
        # init --new with no directory: the checkout's first, a part's too.
        _c(["QS1", "QA1"], action=inew, file_id=fn),
        _c(["QA1", "QS1"], action=inew, file_id=fn),
        _c([], action=inew, file_id=fn),
        _c([], action=inew),
        _c(["QS1", "QA1"], action=inew, file_id=fn, proposal="QS1"),
        # init --rebind: file contradictions closed.
        _c(["QF1", "QA6", "QF2"], action=rb, file_id=fn, checkout="K6"),
        _c(["QF1"], action=rb, file_id=fn, checkout="K6", directory="/w/s"),
        _c([], action=rb, file_id=fn, checkout="K8"),
        _c([], action=rb, file_id=fn, checkout="K9"),
        _c([], action=rb, file_id=fn, directory="/w/r/sub", replaced="F1"),
        _c([], action=rb, file_id=fn, directory="/w/r/sub"),
        _c([], action=rb),
        _c(["QA1"], action=rb, file_id=fn, proposal="QA1"),
    ]


def _other_cases() -> list[dict[str, Any]]:
    return [
        _c([], action="move", record="R1", target="P3", checkout=None),
        _c([], action="move", record="R1", target="P9", checkout=None),
        _c([], action="move", record="R2", target="global", checkout=None),
        _c([], action="move", record="R9", target="P3", checkout=None),
        _c([], action="move", record="R1", checkout=None),
        _c([], action="move", target="P3", checkout=None),
        _c(["QS4"], action="move", record="R1", target="P2", checkout="K1"),
        _c(["QS6"], action="move", record="R1", target="P2", checkout="K5"),
        _c([], action="move", record="R1", target="P3", checkout="K404"),
        _c([], action="unjoin", target="P8", checkout=None),
        _c([], action="unjoin", target="P3", checkout=None),
        _c([], action="unjoin", checkout=None),
        _c(["QS4"], action="unjoin", target="P8", checkout="K1"),
        _c([], action="absorb", target="P3", said="take it"),
        _c([], action="absorb", target="P8"),
        _c([], action="absorb"),
        _c([], action="absorb", target="P3", checkout=None),
        _c([], action="absorb", target="P3", checkout="K404"),
        _c([], action="frob"),
        _c(["QA1"], action="frob", proposal="QA1"),
        _c(["QX"], action="frob", proposal="QX"),
        _c([], action="it's"),
        _c([], action="a'b\"c"),
        _c([], action=""),
        _c([], action="frob", checkout=None),
        _c([], action="Join"),
    ]


def _cases() -> list[dict[str, Any]]:
    return [*_join_cases(), *_new_cases(), *_init_cases(), *_other_cases()]


def generate() -> dict[str, bytes]:
    header = {
        "f": "header",
        "k": enc(_CHECKOUT),
        "p": enc(_PROJECT),
        "q": enc(_QBASE),
        "world": _z(_spelled({**_WORLD, "proposals": _POOL})),
    }
    rows = [_run(c) for c in _cases()]
    return {"membership_declare_entry.jsonl": jsonl([header, *rows])}
