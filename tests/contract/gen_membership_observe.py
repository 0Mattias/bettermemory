"""Fixtures: what a sighting adds (``membership_observe.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership_resolve/observe.rs``.
This pins `_observe` of `membership_resolve` over the real `Membership`
on a recording store (`_Store`: `gen_membership_sight`'s `_SightStub`
with the ``proposal`` kind keyed by id, as `gen_membership_legacy`'s
`_Stub` adds it), the history a stub reader that logs each read, the
token writer a stub that logs the checkout it is given and answers the
case's write, and `membership_alias.rejoin` replaced by a stub that logs
the tenant it is given (the model, the checkout as given and the
sighting are asserted to be the caller's own) and answers the case's
lines.

A case holds ``n`` (a name the kills test finds it by, where it has one), ``tables`` (rows spelled against the header's base rows), ``k`` (the id of the checkout observed, read
from the tables before the model runs), ``loc`` (a sighting as
`gen_membership_ladder` spells it), ``ex`` (the sighting's ``branch``
``b``, ``token_status`` ``ts``, ``file_tracked`` ``ft`` and ``ref_tips``
``tips``), ``keys`` (the remote keys), ``history`` (the reader's
answers: ``holds``, ``objects``, ``fp``, ``blobs``), ``tenant``,
``first``, ``strict``, ``log`` (rows ``[kind, payload]`` the membership
log holds), ``rejoin`` (the stub's lines), ``writer`` (the
token writer's answer by checkout id; no writer where absent) and
``fail`` (``[method, n]``: the n-th store call of that method raises).
It records ``o`` (``[checkout, lines, remint]``: the row of the
checkout returned, the lines and the model's pending re-mint, or
``{"raised": [class, text]}``) and ``calls``: the store, reader, writer
and stub calls in order. A checkout a stub is given is logged as
``[id, project, kind, object, common object, git directory]``.

The cases are made in a child process whose ``PYTHONHASHSEED`` is fixed:
a re-tally reads the held commits and the projects of a commit, which
are sets, so ``order`` records the order this process iterated them, as
`gen_membership_sight` records it. Not gated: every path and name is
ASCII, no file system is read, and nothing nests near the recursion
limit.
"""

from __future__ import annotations

import dataclasses
import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any
from unittest.mock import patch

from bettermemory import membership as mm
from bettermemory import membership_resolve as mr

from ._common import jsonl
from bettermemory.membership_rows import _checkout_row

from .gen_membership_core import _now, _raised, _spelled
from .gen_membership_ladder import _from_tables, _k, _p, _v
from .gen_membership_rows import enc
from .gen_membership_sight import _kv, _location, _observed, _SightStub
from .gen_membership_tally import _Objects
from .gen_membership_views import _w

_HASH_SEED = "1"
_A, _B, _C = "a" * 40, "b" * 40, "c" * 40


class _Store(_SightStub):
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


class _Reader(_Objects):
    """`_Objects` that also lists a commit's blobs."""

    def blobs(self, commit: str) -> list[str]:
        self.calls.append(["blobs", commit])
        return list(self.spec.get("blobs", {}).get(commit, []))


def _sighting(case: dict[str, Any], reader: Any) -> Any:
    ex = case.get("ex", {})
    loc = _location(case, reader)
    return dataclasses.replace(
        loc,
        branch=ex.get("b"),
        token_status=ex.get("ts", loc.token_status),
        file_tracked=ex.get("ft"),
        ref_tips=tuple(ex.get("tips", [])),
    )


def _run(case: dict[str, Any]) -> dict[str, Any]:
    stub = _Store(case.get("tables", {}), case.get("log", []))
    stub.fail = case.get("fail")
    writes = case.get("writer")

    def token_writer(k: Any) -> Any:
        stub.log.append(["writer", _kv(k), k.token, k.token_status])
        got = (writes or {}).get(k.id)
        return None if got is None else tuple(got)

    m = mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        liveness=lambda k, v: "live",
        token_writer=None if writes is None else token_writer,
        now=lambda: _now(["2026-03-04T05:06:07", 0]),
    )
    spec = case.get("history")
    reader = None if spec is None else _Reader(spec, stub.log)
    loc = _sighting(case, reader)
    k = _from_tables(case.get("tables", {}), case.get("k", "K1"))

    def rejoin(model: Any, kk: Any, at: Any, tenant: Any) -> list[str]:
        assert model is m and kk is k and at is loc
        stub.log.append(["rejoin", tenant])
        return list(case.get("rejoin", []))

    out = dict(case)
    order = _observed(case)
    if order is not None:
        out["order"] = order
    out["tables"] = _spelled(case.get("tables", {}))
    try:
        with patch.object(mr, "rejoin", rejoin):
            got, lines = mr._observe(
                m,
                k,
                loc,
                case.get("tenant"),
                first=case.get("first", False),
                strict=case.get("strict", False),
            )
        out["o"] = enc([_checkout_row(got), list(lines), m._remint])
    except Exception as e:  # noqa: BLE001
        out["o"] = _raised(e)
    out["calls"] = enc(stub.log)
    return out


# -- the cases --------------------------------------------------------------------------


def _projects(*extra: Any) -> list[Any]:
    return [_p(p) for p in ("P", "Q", "S")] + list(extra)


def _rem(*pids: str, key: str = "up") -> list[Any]:
    return [{"project": p, "remote_key": key} for p in pids]


def _file(pid: str, fid: str = "F1") -> dict[str, Any]:
    return {"file_id": fid, "project": pid, "evidence": "e"}


#: The root project file of a sighting at /w/r, and one that is a boundary.
_FILES = [["F1", "n", "/w/r", False, None]]
_BOUNDARY = [["F1", "n", "/w/r", True, None]]

#: The checkout observed: K1 of P, with its git directory and a token.
_K1 = {
    "git_dir": "/w/r/.git",
    "token": "tok1",
    "token_status": "present",
    "common_device": "5",
    "common_inode": "50",
}

_SIG = ["h1", ["up"], None, None, False]


def _q(qid: str, kind: str, cands: list[str], **kw: Any) -> dict[str, Any]:
    base: dict[str, Any] = {
        "id": qid,
        "checkout": "K1",
        "kind": kind,
        "candidates_json": cands,
        "evidence_json": {},
        "reason": kind,
        "line": "asked",
        "state": "open",
        "answer": None,
        "answered_by": None,
        "signature_json": None,
        "opened": "2026-01-01T00:00:00",
    }
    return base | kw


def _case(**kw: Any) -> dict[str, Any]:
    """A sighting of K1 at /w/r; `k` is merged into K1's row."""
    tables: dict[str, Any] = {"projects": _projects()}
    for t in (
        "projects",
        "project_remotes",
        "project_witnesses",
        "project_files",
        "project_blobs",
        "declared_remotes",
        "proposals",
    ):
        if t in kw:
            tables[t] = kw.pop(t)
    k1 = _k("K1", **({"project": "P"} | _K1 | kw.pop("k", {})))
    tables["checkouts"] = [k1, *kw.pop("checkouts", [])]
    tables["checkout_views"] = [_v("K1", "/w/r", 1), *kw.pop("checkout_views", [])]
    return {"tables": tables, **kw}


def _token_cases() -> list[dict[str, Any]]:
    sup = {"token_status": "superseded"}
    return [
        # Nothing new but the status.
        _case(),
        _case(ex={"ts": "n/a"}),
        _case(ex={"ts": "written"}),
        # A superseded token: none here, the same, a new one, one written.
        _case(k=sup),
        _case(k=sup, loc={"t": "tok1"}),
        _case(n="new-token", k=sup, loc={"t": "tok2"}),
        _case(k=sup, loc={"t": "", "w": "tok2"}),
        _case(k=sup, loc={"w": "tok1"}),
        # An empty token: the same only as an empty one.
        _case(n="empty-none", k=sup | {"token": None}, loc={"t": "", "w": ""}),
        _case(n="empty-empty", k=sup | {"token": ""}, loc={"t": "", "w": ""}),
        _case(k=sup | {"token": ""}, loc={"t": ""}),
        _case(k={"token": None}, loc={"t": "", "w": ""}),
        # The re-mint with a writer: written, the same, skipped, contended,
        # foreign, none; no git directory; a bare one.
        _case(k=sup, writer={"K1": ["tok9", "written"]}),
        _case(k=sup, writer={"K1": ["tok1", "exists"]}),
        _case(k=sup, writer={"K1": [None, "skipped:other-machine"]}),
        _case(k=sup, writer={"K1": [None, "contended"]}),
        _case(k=sup, writer={"K1": ["tok7", "exists"]}),
        _case(k=sup, writer={}),
        _case(k=sup | {"git_dir": None}, writer={"K1": ["tok9", "written"]}),
        _case(k=sup | {"kind": "bare"}, writer={"K1": ["tok9", "written"]}),
        _case(k=sup, writer={"K1": ["tok9", "written"]}, fail=["put", 1]),
    ]


def _head_cases() -> list[dict[str, Any]]:
    return [
        # A head already witnessed (in another case), a new one read and
        # unread, one that is not a full id, an empty one.
        _case(loc={"h": _A}, project_witnesses=[_w("P", _A.upper(), 1)]),
        _case(loc={"h": _A}),
        _case(
            loc={"h": _A},
            history={"fp": {_A: "fp1"}, "blobs": {_A: ["x2", "x1"]}},
            project_witnesses=[_w("P", _B, 1)],
            project_blobs=[{"project": "P", "witness": _B, "blob": "x1"}],
        ),
        _case(loc={"h": "abc"}),
        _case(loc={"h": ""}),
        # The head and branch copied together.
        _case(loc={"h": _A}, ex={"b": "main"}, k={"last_head": _A}),
        _case(loc={"h": _A}, ex={"b": "main"}, k={"last_head": _A, "branch": "main"}),
        _case(ex={"b": "main"}, k={"branch": "main"}),
        _case(loc={"h": _A}, fail=["next_number", 1]),
    ]


def _remote_cases() -> list[dict[str, Any]]:
    other = {
        "checkouts": [
            _k("K2", "P", remotes_json=["old"], common_device="6", common_inode="60")
        ],
        "checkout_views": [_v("K2", "/w/two", 2)],
    }
    same_common = {
        "checkouts": [
            _k("K2", "P", remotes_json=["old"], common_device="5", common_inode="50")
        ],
    }
    old = {"remotes_json": ["old", "older"]}
    return [
        # New keys added; the checkout's remotes replaced, sorted.
        _case(keys=["up", "a-up"]),
        _case(keys=["up"], k={"remotes_json": ["up"]}, project_remotes=_rem("P")),
        # Diverged, with others: asked; no others; others with the same
        # common object; the root file bound here; a question open; first;
        # a key the project already has; no keys recorded.
        _case(n="diverged", keys=["new", "b-new"], k=old, **other),
        _case(
            n="diverged-elsewhere", keys=["new"], k={"remotes_json": ["kit"]}, **other
        ),
        _case(
            n="diverged-no-address",
            keys=["new"],
            k=old,
            checkouts=[_k("K2", "P", common_device="6", common_inode="60")],
        ),
        _case(keys=["new"], k=old),
        _case(n="same-common", keys=["new"], k=old, **same_common),
        _case(
            keys=["new"],
            k=old,
            loc={"files": _FILES},
            project_files=[_file("P")],
            **other,
        ),
        _case(
            keys=["new"],
            k=old,
            loc={"files": _FILES},
            project_files=[_file("Q")],
            **other,
        ),
        _case(
            keys=["new"],
            k=old,
            proposals=[_q("Q1", "subproject_contradiction", ["Q"])],
            **other,
        ),
        _case(keys=["new"], k=old, first=True, **other),
        _case(keys=["new"], k=old, project_remotes=_rem("P", key="new"), **other),
        _case(keys=["new"], k={"remotes_json": []}, **other),
        _case(keys=["old", "new"], k=old, **other),
        # A diverged question open blocks the remotes; the root file bound
        # to the project closes it (not when first, nor when bound
        # elsewhere).
        _case(
            n="blocked",
            keys=["new"],
            k=old,
            proposals=[_q("Q1", "remote_diverged", ["P"])],
        ),
        _case(
            keys=["new"],
            k=old,
            loc={"files": _FILES},
            project_files=[_file("P")],
            proposals=[_q("Q1", "remote_diverged", ["P"])],
        ),
        _case(
            keys=["new"],
            loc={"files": _FILES},
            project_files=[_file("P")],
            proposals=[_q("Q1", "remote_diverged", ["P"])],
            first=True,
        ),
        _case(
            keys=["new"],
            loc={"files": _FILES},
            projects=_projects(_p("T", provisional="2026-01-01")),
            project_files=[_file("T")],
            k={"project": "T"},
            proposals=[_q("Q1", "remote_diverged", ["T"])],
        ),
        _case(
            keys=["new"],
            k=old,
            loc={"r": None, "cwd": "/w/c"},
            fail=["next_id", 1],
            **other,
        ),
        # The question ends when its remote is the project's: changed back, or
        # new to the project since; not when first.
        *(
            _case(
                n=f"diverged-{n}",
                keys=keys,
                k=old,
                project_remotes=_rem("P", key="old") + _rem("P", key="new"),
                proposals=[_q("Q1", "remote_diverged", ["P"])],
                first=first,
            )
            for n, keys, first in [
                ("back", ["old"], False),
                ("settled", ["new", "x"], False),
                ("still", ["other"], False),
                ("first", ["new"], True),
            ]
        ),
        # An empty root: the line quotes the cwd, as `loc.root or loc.cwd`.
        _case(
            n="empty-root-diverged",
            keys=["new"],
            k=old,
            loc={"r": "", "cwd": "/w/c"},
            **other,
        ),
    ]


def _file_cases() -> list[dict[str, Any]]:
    prov = _projects(_p("T", provisional="2026-01-01"), _p("U", provisional=""))
    folder = {"kind": "folder", "r": None, "files": [["F1", "n", "/w/f", False, None]]}
    return [
        # Unbound: bound here (tracked, a boundary, a folder with no root);
        # on a provisional project only when first.
        _case(loc={"files": _FILES}),
        _case(n="tracked", loc={"files": _BOUNDARY}, ex={"ft": True}),
        _case(loc={"files": _FILES}, ex={"ft": False}),
        _case(n="folder", loc=folder),
        _case(loc={"files": [["F1", "n", "/w/other", False, None]]}),
        _case(
            n="provisional", loc={"files": _FILES}, projects=prov, k={"project": "T"}
        ),
        _case(loc={"files": _FILES}, projects=prov, k={"project": "T"}, first=True),
        _case(loc={"files": _FILES}, projects=prov, k={"project": "U"}),
        # Bound here; bound elsewhere: asked, already asked, on a
        # provisional project, to a project not known, after the project
        # was merged.
        _case(loc={"files": _FILES}, project_files=[_file("P")]),
        _case(loc={"files": _FILES}, project_files=[_file("Q")]),
        _case(loc={"files": _FILES}, project_files=[_file("Q")], first=True),
        _case(
            loc={"files": _FILES},
            project_files=[_file("Q")],
            proposals=[_q("Q4", "file_contradiction", ["Q"])],
        ),
        _case(
            loc={"files": _FILES},
            project_files=[_file("Q")],
            proposals=[_q("Q4", "file_contradiction", ["Q"], checkout="K2")],
        ),
        _case(
            loc={"files": _FILES},
            project_files=[_file("Q")],
            projects=prov,
            k={"project": "T"},
        ),
        # An open question about the file goes with it, with its cause, and
        # with the project it asked about; not at a first sight.
        *(
            _case(
                n=f"withdrawn-{n}",
                loc={"files": files},
                project_files=bound,
                projects=_projects(_p("Q9", merged_into="Q")),
                proposals=[_q("Q4", "file_contradiction", ["Q9"])],
                first=first,
            )
            for n, files, bound, first in [
                ("gone", [], [_file("Q")], False),
                ("unbound", _FILES, [], False),
                ("ours", _FILES, [_file("P")], False),
                ("third", _FILES, [_file("S")], False),
                ("not", _FILES, [_file("Q")], False),
                ("first", [], [_file("Q")], True),
            ]
        ),
        _case(n="unknown-bound", loc={"files": _FILES}, project_files=[_file("Z")]),
        _case(
            loc={"files": _FILES},
            project_files=[_file("Z")],
            proposals=[_q("Q4", "file_contradiction", ["Z"], state="answered")],
        ),
        _case(
            loc={"files": _FILES},
            project_files=[_file("Q")],
            projects=_projects(_p("Q2", merged_into="P")),
            k={"project": "Q2"},
        ),
        _case(loc={"files": _FILES}, project_files=[_file("Q")], fail=["put", 1]),
        # A folder with an empty root: the evidence names the empty root,
        # the question's line the cwd.
        _case(n="empty-root-bound", loc=folder | {"r": "", "cwd": "/w/c"}),
        _case(
            n="empty-root-file",
            loc=folder | {"r": "", "cwd": "/w/c"},
            project_files=[_file("Q")],
        ),
        # The project observed is not known.
        _case(k={"project": "Z"}),
        # Bound to a placeholder: bound here where its clone is asked about
        # this project, asked where it is asked about another or was answered.
        *(
            _case(
                n=f"placeholder-{n}",
                loc={"files": _FILES},
                projects=_projects(
                    _p("T", provisional="one_witness"), _p("P9", merged_into="P")
                ),
                project_files=[_file("T")],
                checkouts=[_k("K2", "T")],
                proposals=[_q("Q1", "first_sight", cands, checkout="K2", state=state)],
            )
            for n, cands, state in [
                ("ours", ["S", "P9"], "open"),
                ("another", ["S"], "open"),
                ("answered", ["P"], "answered"),
            ]
        ),
    ]


def _first_sight_cases() -> list[dict[str, Any]]:
    """Open first-sight questions: P is provisional, Q holds the
    evidence."""
    prov = _projects(_p("Q2", merged_into="Q"))
    prov[0] = _p("P", provisional="2026-01-01")
    born = {"h": _A}
    sig = [_A, ["up"], None, "tok1", False]
    held = {
        "projects": prov,
        "project_remotes": _rem("Q"),
        "project_witnesses": [_w("P", _A, 1), _w("Q", _B, 2)],
        "loc": born | {"t": "tok1"},
        "keys": ["up"],
        "history": {"holds": [_B]},
        "k": {"last_head": _A, "remotes_json": ["up"]},
    }
    by_file = {
        "projects": prov,
        "project_remotes": _rem("Q"),
        "project_files": [_file("Q")],
        "loc": {"files": _FILES, "t": "tok1"},
        "keys": ["up"],
        "k": {"remotes_json": ["up"]},
    }
    known = {"Q": ["H", "R"], "S": ["R"]}
    ask = _q("Q1", "first_sight", ["S", "Q"], signature_json=sig, evidence_json=known)
    learned: list[tuple[str, dict[str, Any], dict[str, Any], dict[str, Any]]] = [
        ("remote", {"Q": ["H"], "S": ["R"]}, {}, {}),
        (
            "head",
            {"Q": ["R"]},
            {"candidates_json": ["Q"]},
            {"project_witnesses": [_w("Q", _A, 1)], "history": {"holds": [_A]}},
        ),
        (
            "file",
            {"S": ["H"], "Q": ["R"]},
            {"signature_json": [_A, ["up"], "F1", "tok1", False]},
            {
                "project_files": [_file("Q")],
                "loc": born | {"t": "tok1", "files": _FILES},
            },
        ),
        ("merged", {"Q2": ["H", "R"]}, {"candidates_json": ["Q2"]}, {}),
        ("strict", {"Q": ["H"]}, {}, {}),
        ("ours", known, {"candidates_json": ["P"]}, {}),
    ]
    return [
        # The signature unchanged: nothing asked again; changed: by history.
        _case(n="same-sig", proposals=[ask], **held),
        _case(n="by-history", proposals=[ask | {"signature_json": None}], **held),
        _case(
            n="zero-sig",
            proposals=[ask | {"signature_json": [_A, ["up"], None, "tok1", 0]}],
            **held,
        ),
        _case(
            proposals=[ask | {"signature_json": [_A, ["x"], None, "tok1", False]}],
            **held,
        ),
        _case(proposals=[ask | {"signature_json": [_A, ["up"]]}], tenant="ten", **held),
        # A merge made two candidates one: asked again with the same
        # signature.
        _case(
            n="collapsed",
            proposals=[ask | {"candidates_json": ["S", "Q", "Q2"]}],
            **held,
        ),
        _case(proposals=[ask | {"candidates_json": ["Q2", "S", "Q"]}], **held),
        # By the project file.
        _case(n="by-file", proposals=[ask | {"signature_json": None}], **by_file),
        # Strict: asked again, not answered, no rejoin.
        _case(
            n="strict", proposals=[ask | {"signature_json": None}], strict=True, **held
        ),
        # Two strong; none strong; a contradiction.
        _case(
            proposals=[ask | {"signature_json": None}],
            **(
                held
                | {
                    "project_remotes": _rem("Q", "S"),
                    "project_witnesses": [
                        _w("P", _A, 1),
                        _w("Q", _B, 2),
                        _w("S", _C, 3),
                    ],
                    "history": {"holds": [_B, _C]},
                }
            ),
        ),
        _case(proposals=[ask | {"signature_json": None}], **(held | {"history": None})),
        _case(
            proposals=[ask | {"signature_json": None}],
            **(
                by_file
                | {"project_witnesses": [_w("Q", _B, 1)], "history": {"holds": []}}
            ),
        ),
        _case(
            proposals=[ask | {"signature_json": None}],
            **(
                held
                | {
                    "project_files": [_file("S")],
                    "loc": born | {"t": "tok1", "files": _FILES},
                }
            ),
        ),
        # Two questions: one answered, the next re-tallied after the merge.
        _case(
            proposals=[
                ask | {"signature_json": None},
                _q("Q2", "first_sight", ["P", "S"]),
                _q("Q3", "legacy", ["P"]),
            ],
            **held,
        ),
        _case(proposals=[ask | {"signature_json": None}], fail=["put", 2], **held),
        # The signature is the same and a project it names learned of the
        # checkout: its remote, its HEAD, its file; a merged one's evidence;
        # what was known already; strict. Merged with the one it names.
        *(
            _case(
                n=f"learned-{n}",
                strict=n == "strict",
                proposals=[ask | {"evidence_json": had} | more],
                **(held | tables),
            )
            for n, had, more, tables in learned
        ),
        # First: the questions are left.
        _case(proposals=[ask | {"signature_json": None}], first=True, **held),
    ]


def _late_cases() -> list[dict[str, Any]]:
    """P, minted as new, from this sighting on holds Q's commits and names its
    remote; and each fact that keeps it from being asked."""
    minted = ["project_minted", json.dumps({"project": "P", "reason": "new"})]
    put = [
        "checkout_put",
        json.dumps({"checkout": {"id": "K1", "project": "P"}}),
    ]
    split = ["project_minted", json.dumps({"project": "P", "reason": "declared_split"})]
    other = ["project_unmerged", json.dumps({"project": "S"})]
    common = ["5", "50", "b"]
    base: dict[str, Any] = {
        "project_remotes": _rem("Q"),
        "project_witnesses": [_w("Q", _B, 1)],
        "loc": {"h": _A, "t": "tok1", "c": common},
        "keys": ["up"],
        "history": {"holds": [_B]},
        "log": [minted, other, put],
        "k": {"common_birth": "b"},
    }
    seen = {"common_birth": "b", "last_head": _A, "remotes_json": ["up"]}
    nine = {"common_device": "5", "common_inode": "50", "common_birth": "b"}
    apart = _q("Q1", "first_sight", ["Q"], checkout="K9", state="answered")
    return [
        _case(n="late", **base),
        _case(n="late-strict", strict=True, **base),
        _case(first=True, **base),
        _case(n="late-same", **base | {"k": seen}),
        _case(**base | {"tenant": "ten"}),
        _case(**base | {"history": {}}),
        _case(**base | {"keys": ["up", "own"]}),
        _case(**base | {"project_remotes": _rem("P", "Q") + _rem("P", key="own")}),
        _case(**base | {"log": [split, put]}),
        _case(**base | {"log": [put]}),
        _case(
            **base
            | {"log": [minted, ["project_unmerged", json.dumps({"project": "P"})], put]}
        ),
        _case(**base | {"checkouts": [_k("K2", "P")]}),
        _case(**base | {"project_files": [_file("P", "F9")]}),
        _case(**base | {"proposals": [_q("Q4", "legacy", ["S"])]}),
        _case(
            **base
            | {
                "checkouts": [_k("K9", "P", **nine)],
                "checkout_views": [_v("K9", "/w/nine", 2)],
                "proposals": [apart],
            }
        ),
        _case(
            **base
            | {
                "projects": [_p("P"), _p("Q", provisional="one_witness")],
            }
        ),
        _case(
            **base
            | {
                "project_remotes": _rem("Q", "S"),
                "project_witnesses": [_w("Q", _B, 1), _w("S", _B, 2)],
            }
        ),
        # Asked already: another sighting's evidence joins nothing.
        _case(
            **base
            | {
                "loc": {"h": _C, "t": "tok1", "c": common},
                "proposals": [_q("Q1", "first_sight", ["Q"], reason="connected_later")],
            }
        ),
    ]


def _rejoin_cases() -> list[dict[str, Any]]:
    return [
        _case(n="rejoin", rejoin=["alias line"], tenant="ten"),
        _case(rejoin=["alias line"], strict=True),
        _case(rejoin=["alias line"], first=True),
        _case(rejoin=["one", "two"], loc={"h": _A}),
    ]


def _manifest_cases() -> list[dict[str, Any]]:
    folder = {
        "kind": "folder",
        "r": "/w/f",
        "files": [["F1", "n", "/w/f", False, None]],
    }
    return [
        # Unborn with no token: copied; the same one: kept; none: kept.
        _case(loc={"mf": "m1"}, k={"token": None}),
        _case(loc={"mf": "m1"}, k={"token": None, "manifest_json": {"name": "m1"}}),
        _case(k={"token": None, "manifest_json": {"name": "m1"}}),
        _case(loc={"mf": "m1"}, k={"token": ""}),
        # A token: kept, unless a folder; born: kept, unless a folder.
        _case(n="manifest-token", loc={"mf": "m1"}),
        _case(loc={"mf": "m1", "t": "tok3"}, k={"token": None}),
        _case(loc={"mf": "m1", "h": _A}, k={"token": None}),
        _case(loc={"mf": "m1", "h": _A} | folder, k={"kind": "folder"}),
        _case(loc={"mf": "m1"}, ex={"tips": [_B]}, k={"token": None}),
    ]


def _bases() -> dict[str, Any]:
    """The header's base rows: K1 as `_case` writes it, its view, a
    project and an open question."""
    return {
        "checkout": enc(_k("K1", **({"project": "P"} | _K1))),
        "view": enc(_v("K1", "/w/r", 1)),
        "project": enc(_p("P")),
        "proposal": enc(_q("Q1", "first_sight", ["P", "Q"])),
    }


def _z(v: Any) -> Any:
    """A row spelled ``{"$k": [base, {column: value}]}``, as
    `gen_membership_ladder._z` spells it over this file's base rows."""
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


def _rows() -> list[Any]:
    """Every row past the header, made in this process."""
    cases = [
        *_token_cases(),
        *_head_cases(),
        *_remote_cases(),
        *_file_cases(),
        *_first_sight_cases(),
        *_late_cases(),
        *_rejoin_cases(),
        *_manifest_cases(),
    ]
    return [_z(_run(c)) for c in cases]


def generate() -> dict[str, bytes]:
    child = (
        "from tests.contract.gen_membership_observe import _rows; "
        "import json; print(json.dumps(_rows()))"
    )
    output = subprocess.check_output(
        [sys.executable, "-c", child],
        cwd=Path(__file__).resolve().parents[2],
        env={**os.environ, "PYTHONHASHSEED": _HASH_SEED},
        text=True,
    )
    header = {"f": "header", "base": _bases(), "hash_seed": _HASH_SEED}
    return {"membership_observe.jsonl": jsonl([header, *json.loads(output)])}
