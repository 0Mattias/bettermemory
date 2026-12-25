"""Fixtures: the ladder's entry (``membership_resolve.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership_resolve/resolve.rs``.
This pins `resolve`, `_resolve`, `_caller` and `_resolve_repository` of
`membership_resolve` over the real `Membership` on the recording store of
`gen_membership_folder` (`_SightStub` with the ``proposal`` kind), every
rung they reach the reference's own (`_rung_two`, `_first_sight`, `_ask`,
`_new`, `_observe`, `_resolve_folder`, `_settle_unresolved` and the
rest), with these replaced by stubs that log their arguments into the
store's log and answer the case's values: `_subproject` (``sub``),
`prefetch_declared` (which runs ``beside`` itself and then keeps the
case's ``spellings`` in the liveness span; ``prefetch_raises`` makes it
raise after), `_token_read` (``disk``) and `_shared_remint` (``remint``)
as `gen_membership_rung` stubs them, `membership_alias.rejoin`
(``rejoin``) and `membership_alias.planned` (which answers nothing). The
history is `gen_membership_tally`'s `_Objects`, or with ``git`` a reader
that also answers `independent` (``answer``). ``needs`` names commit sets
`_resolve` raises `NeedIndependent` for, one per attempt, before the
real one runs; ``outer`` opens the caller's batch; ``declared`` is the
``declared`` map passed in; ``caller`` makes each attempt `_caller` at
its checkout ``k`` with its ``outcome``, ``proposal`` and ``witnesses``
in place of the ladder, for the arguments no rung passes it. ``_DIR_PATHS`` is ``posixpath`` for every
case, so no row follows the host.

A case holds ``n`` (its name), ``tables``, ``log``, ``fail``, ``loc`` (a
sighting as `gen_membership_ladder` spells it, with ``ev`` evicted and
``d`` its detail), ``keys``, ``shallow``, ``states``, ``history`` and
``strict``. It records ``o`` (the whole `Resolution` as
`gen_membership_folder` spells it, ``{"need": commits}`` or ``{"raised":
[class, text]}``), ``kept`` (the ``declared`` map after) and ``calls``:
the store, reader and stub calls in order. The drawn row pins 1,000
locations drawn by `_Lcg` from ``seed``: ``count`` and the SHA-256 of
their answers and calls in order.

The cases are made in a child process whose ``PYTHONHASHSEED`` is fixed,
as `gen_membership_sight` makes them: a tally's sets reach the order of
its witnesses, so ``order`` records it. Not gated: every path and name is
ASCII, no file system is read (no case's checkout has a view a restated
first sight would read a project file under), and nothing nests deep.
"""

from __future__ import annotations

import dataclasses
import hashlib
import json
import os
import posixpath
import subprocess
import sys
from pathlib import Path
from typing import Any
from contextlib import ExitStack
from unittest.mock import patch

from bettermemory import membership as mm
from bettermemory import membership_alias as ma
from bettermemory import membership_records as mrec
from bettermemory import membership_resolve as mr
from bettermemory.membership_records import NeedIndependent

from ._common import jsonl
from .gen_membership_core import _now, _raised, _spelled
from .gen_membership_folder import _resolution, _Stub
from .gen_membership_ladder import _bases, _k, _p, _v, _z
from .gen_membership_observe import _Reader
from .gen_membership_rows import _PROPOSAL, _Lcg, enc
from .gen_membership_shared_heal import _JOIN, _KEPT, _LATER, _LOC, _THERE
from .gen_membership_sight import _location, _observed
from .gen_membership_alias_rules import _mint, _put
from .gen_membership_views import _w

_SEED = 20261213
_DRAWS = 1000
_HASH_SEED = "1"
_A, _B, _C = "a" * 40, "b" * 40, "c" * 40
_D, _I = "16777220", "123"
_BIRTH = "1700000000.5"
_BORN = [_D, _I, _BIRTH]


class _Git(_Reader):
    """`gen_membership_observe`'s reader that is an `IndependentReader`:
    each reading logged."""

    def independent(self, commits: Any) -> Any:
        self.calls.append(["independent", list(commits)])
        answer = self.spec.get("answer")
        return None if answer is None else frozenset(answer)


def _sighting(case: dict[str, Any], reader: Any) -> Any:
    spec = case.get("loc", {})
    return dataclasses.replace(
        _location(case, reader),
        evicted=spec.get("ev", False),
        detail=spec.get("d", ""),
    )


class _WiredStub(_Stub):
    """`_Stub` as the alias rule reads a store: with a store id, and a
    committed sequence number that is None (every row read is committed)."""

    store_id = "S1"

    def committed_seq(self) -> int | None:
        self._note("committed")
        return None


def _run(case: dict[str, Any], wired: bool = False) -> dict[str, Any]:  # noqa: PLR0915
    stub = (_WiredStub if wired else _Stub)(case.get("tables", {}), case.get("log", []))
    stub.fail = case.get("fail")
    stub.outer = case.get("outer", False)
    log = stub.log
    states = case.get("states", {})
    m = mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        liveness=lambda k, v: str(states.get(v.path, "gone")),
        now=lambda: _now(["2026-03-04T05:06:07", 0]),
    )

    def shared(k: Any, loc: Any, found: Any) -> bool:
        log.append(["remint", k.id, found])
        return bool(case.get("remint", False))

    disk = case.get("disk", {})

    def read(git_dir: str) -> Any:
        log.append(["read", git_dir])
        return disk.get(git_dir)

    sub = case.get("sub")

    def subproject(loc: Any, k: Any, pid: str) -> Any:
        log.append(["subproject", k.id, pid])
        return (None, []) if sub is None else (sub[0], list(sub[1]))

    spellings = case.get("spellings", {})

    def prefetch(locs: Any, *, beside: Any, kept: Any) -> None:
        log.append(
            [
                "prefetch",
                [loc.cwd for loc in locs],
                None if kept is None else [[f, s] for f, s in kept.items()],
            ]
        )
        beside()
        for f, s in spellings.items():
            m._live[(mr._DECLARED, f)] = s  # type: ignore[index]
        if case.get("prefetch_raises"):
            raise ValueError("unread")

    def rejoin(model: Any, k: Any, at: Any, tenant: Any) -> list[str]:
        assert model is m
        log.append(["rejoin", k.id, tenant])
        return list(case.get("rejoin", []))

    def planned(model: Any, projects: Any, at: Any, k: Any = None) -> Any:
        assert model is m
        log.append(["planned", sorted(projects), None if k is None else k.id])
        return [], []

    needs = [tuple(n) for n in case.get("needs", [])]
    real = m._resolve

    direct = case.get("caller")

    def attempt(loc: Any, strict: bool) -> Any:
        log.append(["attempt", loc.token])
        if needs:
            raise NeedIndependent(needs.pop(0))
        if direct is not None:
            return m._caller(
                m.checkout(direct["k"]),
                loc,
                "direct",
                direct["outcome"],
                [],
                None,
                proposal=direct.get("proposal"),
                witnesses=direct.get("witnesses"),
            )
        return real(loc, strict)

    if not wired:
        m._shared_remint = shared  # type: ignore[method-assign]
        m._subproject = subproject  # type: ignore[method-assign]
        m.prefetch_declared = prefetch  # type: ignore[method-assign,assignment]
    m._resolve = attempt  # type: ignore[method-assign]
    views = case.get("spellings", {})
    viewed: list[str] = []

    def view(folder: str) -> str:
        viewed.append(folder)
        if folder not in views:
            raise OSError(folder)
        return str(views[folder])

    spec = case.get("history")
    reader = None
    if spec is not None:
        reader = (_Git if spec.get("git") else _Reader)(spec, log)
    loc = _sighting(case, reader)
    if wired:
        # The alias rule reads the keys as the sets they are.
        loc = dataclasses.replace(
            loc,
            remote_keys=frozenset(loc.remote_keys),
            alias_keys=frozenset(case.get("alias", [])),
            other_keys=frozenset(case.get("others", [])),
        )
    declared = case.get("declared")
    kept = None if declared is None else dict(declared)
    out = dict(case)
    order = _observed(case)
    if order is not None:
        out["order"] = order
    out["tables"] = _spelled(case.get("tables", {}))
    saved = mrec._DIR_PATHS
    mrec._DIR_PATHS = posixpath
    try:
        with ExitStack() as stack:
            stack.enter_context(patch.object(mr, "_token_read", read))
            if wired:
                ma._clear()
                stack.enter_context(patch.object(mr, "view_path", view))
            else:
                stack.enter_context(patch.object(mr, "rejoin", rejoin))
                stack.enter_context(patch.object(mr, "planned", planned))
            res = mr.resolve(m, loc, strict=case.get("strict", False), declared=kept)
        out["o"] = enc(_resolution(res))
    except NeedIndependent as e:
        out["o"] = {"need": list(e.commits)}
    except Exception as e:  # noqa: BLE001
        out["o"] = _raised(e)
    finally:
        mrec._DIR_PATHS = saved
    assert m._ancestry is None and m._live is None
    if kept is not None:
        out["kept"] = [[f, s] for f, s in kept.items()]
    out["calls"] = enc(log)
    if wired:
        out["viewed"] = sorted(viewed)
        out["keys"] = list(loc.remote_keys)
    return out


# -- the cases --------------------------------------------------------------------------


def _projects(*extra: dict[str, Any]) -> list[dict[str, Any]]:
    out = {p["id"]: p for p in [_p("P1"), _p("P2"), _p("P3")]}
    for p in extra:
        out[p["id"]] = p
    return list(out.values())


def _case(n: str, **kw: Any) -> dict[str, Any]:
    tables = {"projects": _projects()}
    for t in (
        "projects",
        "project_remotes",
        "project_witnesses",
        "project_files",
        "checkouts",
        "checkout_views",
        "proposals",
        "homes",
    ):
        if t in kw:
            tables[t] = kw.pop(t)
    return {"n": n, "tables": tables, **kw}


#: A checkout of P1 at the sighting's object and birth, seen at /w/r.
_KNOWN = _k("K1", "P1", object_birth=_BIRTH, token="tok", git_dir="/w/r/.git")
_SEEN = [_v("K1", "/w/r", 1)]
_HERE = {"o": _BORN, "t": "tok", "h": _A}


def _q(qid: str, line: str, **kw: Any) -> dict[str, Any]:
    return (
        dict(
            _PROPOSAL,
            id=qid,
            checkout="K1",
            kind="remote_diverged",
            candidates_json=["P1", "P2"],
            evidence_json={},
            line=line,
        )
        | kw
    )


def _ladder_cases() -> list[dict[str, Any]]:
    known = {"checkouts": [_KNOWN], "checkout_views": _SEEN}
    ws = [["F9", "ws", "/w", True, None]]
    folder = {
        "kind": "folder",
        "st": "outside",
        "r": "/w/f",
        "cwd": "/w/f",
        "g": None,
        "o": ["1", "50", None],
        "files": [["F1", "fold", "/w/f", False, None]],
    }
    return [
        _case("unreadable", loc={"st": "indeterminate", "d": "denied"}),
        _case("unreadable_in_batch", loc={"st": "indeterminate"}, outer=True),
        _case("evicted_known", loc=dict(_HERE, ev=True, d="HEAD"), **known),
        _case(
            "evicted_known_by_token",
            loc={"ev": True, "t": "tok", "o": [_D, _I, None]},
            checkouts=[_k("K1", "P1", token="tok")],
            checkout_views=_SEEN,
        ),
        _case("evicted_unknown", loc={"ev": True, "r": None, "cwd": "/w/c"}),
        # `loc.root or loc.cwd`: an empty root is no root.
        _case("evicted_unknown_empty_root", loc={"ev": True, "r": "", "cwd": "/w/c"}),
        _case(
            "evicted_unknown_detail",
            loc={"ev": True, "d": "bettermemory.toml", "files": ws},
        ),
        _case("outside", loc={"st": "outside", "r": None, "kind": None, "cwd": "/w/c"}),
        _case(
            "outside_in_workspace",
            loc={"st": "outside", "r": None, "kind": None, "cwd": "/w/c", "files": ws},
        ),
        _case("folder_first_sight", loc=folder, enclosing=[]),
        _case(
            "folder_known",
            loc=folder,
            projects=_projects(_p("P4", folder=1)),
            project_files=[{"file_id": "F1", "project": "P4", "evidence": "e"}],
            checkouts=[
                _k(
                    "K4",
                    "P4",
                    kind="folder",
                    object_device="1",
                    object_inode="50",
                    git_dir=None,
                )
            ],
            checkout_views=[_v("K4", "/w/f", 1)],
        ),
        _case(
            "folder_declared_spelling",
            loc=folder,
            spellings={"/w/f": "/w/f"},
            declared={"/w/x": None},
        ),
        # The declaration's stored folder is not the location's; the
        # spelling `prefetch_declared` kept for it is.
        _case(
            "folder_declared_through_spelling",
            loc=dict(
                folder,
                r="/w/link",
                cwd="/w/link",
                files=[["F1", "fold", "/w/link", False, None]],
            ),
            projects=_projects(_p("P4", folder=1)),
            project_files=[{"file_id": "F1", "project": "P4", "evidence": "e"}],
            log=[["project_file_bound", _BOUND_BY_DECLARATION]],
            spellings={"/w/real": "/w/link"},
        ),
        _case(
            "folder_declared_spelling_elsewhere",
            loc=dict(
                folder,
                r="/w/link",
                cwd="/w/link",
                files=[["F1", "fold", "/w/link", False, None]],
            ),
            projects=_projects(_p("P4", folder=1)),
            project_files=[{"file_id": "F1", "project": "P4", "evidence": "e"}],
            log=[["project_file_bound", _BOUND_BY_DECLARATION]],
            spellings={"/w/real": "/w/other"},
        ),
    ]


#: A `project_file_bound` row of a declaration made in /w/real.
_BOUND_BY_DECLARATION = json.dumps(
    {"file_id": "F1", "project": "P4", "evidence": "declaration:u", "dir": "/w/real"}
)


def _repository_cases() -> list[dict[str, Any]]:
    later = dict(_LATER, object_birth=None)
    heal = [_KEPT, later, dict(_THERE)]
    lr = dict(_LOC)
    homes = [{"checkout": "K2", "project": "P2", "record_id": "r1"}]
    return [
        _case("rung_two_birth", loc=_HERE, checkouts=[_KNOWN], checkout_views=_SEEN),
        _case(
            "rung_two_token",
            loc={"t": "tok", "o": [_D, _I, None], "h": _A},
            checkouts=[_k("K1", "P1", token="tok")],
            checkout_views=_SEEN,
        ),
        _case(
            "rung_two_first",
            loc=lr,
            checkouts=heal,
            homes=homes,
            log=[_JOIN],
            remint=True,
        ),
        _case("rung_two_settled", loc=lr, checkouts=heal, log=[_JOIN], remint=True),
        _case(
            "folder_became_repository",
            loc={
                "files": [["F1", "fold", "/w/r", False, None]],
                "ro": ["1", "50", None],
            },
            projects=_projects(_p("P4", folder=1)),
            project_files=[{"file_id": "F1", "project": "P4", "evidence": "e"}],
            checkouts=[
                _k(
                    "K4",
                    "P4",
                    kind="folder",
                    object_device="1",
                    object_inode="50",
                    git_dir=None,
                )
            ],
            checkout_views=[_v("K4", "/w/r", 1)],
        ),
        _case(
            "by_common",
            loc={"kind": "linked", "c": ["5", "6", "b"], "o": ["7", "8", None]},
            checkouts=[
                _k("K1", "P2", common_device="5", common_inode="6", common_birth="b")
            ],
            checkout_views=[_v("K1", "/w/main", 1)],
        ),
        _case("first_sight_new", loc={"h": _A}, history={"holds": []}),
        _case(
            "first_sight_join",
            loc={"h": _A},
            keys=["up"],
            project_remotes=[{"project": "P2", "remote_key": "up"}],
            project_witnesses=[_w("P2", _A, 1)],
            history={"holds": [_A]},
        ),
        _case(
            "first_sight_asks",
            keys=["up"],
            project_remotes=[{"project": "P2", "remote_key": "up"}],
        ),
        _case(
            "first_sight_superseded",
            loc={"h": _A, "t": "tok1", "g": "/w/r/.git"},
            history={"holds": [_A]},
            project_witnesses=[_w("P1", _A, 1), _w("P2", _C, 2)],
            checkouts=[_k("K5", "P2", token="tok1", object_device="9")],
            checkout_views=[_v("K5", "/w/q", 1)],
        ),
        _case(
            "first_sight_superseded_asks",
            loc={"t": "tok1"},
            keys=["up"],
            project_remotes=[{"project": "P1", "remote_key": "up"}],
            checkouts=[_k("K5", "P2", token="tok1", object_device="9")],
            checkout_views=[_v("K5", "/w/q", 1)],
            history={"holds": []},
        ),
        _case("store_fails", loc=_HERE, fail=["record", 1], **_KNOWN_TABLES),
        _case(
            "token_read_now",
            loc=dict(_HERE, t=None, w=None),
            disk={"/w/r/.git": "tok"},
            checkouts=[_KNOWN],
            checkout_views=_SEEN,
        ),
        _case(
            "in_batch", loc=_HERE, outer=True, checkouts=[_KNOWN], checkout_views=_SEEN
        ),
        _case(
            "rejoin_lines",
            loc=_HERE,
            rejoin=["rejoined"],
            checkouts=[_KNOWN],
            checkout_views=_SEEN,
        ),
        _case("prefetch_raises", loc=_HERE, prefetch_raises=True, **_KNOWN_TABLES),
    ]


_KNOWN_TABLES = {"checkouts": [_KNOWN], "checkout_views": _SEEN}

_TIE = {
    "loc": {"h": _A},
    "keys": ["up"],
    "project_remotes": [
        {"project": "P1", "remote_key": "up"},
        {"project": "P2", "remote_key": "up"},
    ],
    "project_witnesses": [_w("P1", _A, 1), _w("P2", _B, 2)],
}


def _need_cases() -> list[dict[str, Any]]:
    git = {"holds": [_A, _B], "git": True}
    return [
        _case("need_answered", history=dict(git, answer=[_B]), **_TIE),
        _case("need_answered_none", history=git, **_TIE),
        _case("need_without_git", history={"holds": [_A, _B]}, **_TIE),
        _case("need_in_batch", history=dict(git, answer=[_B]), outer=True, **_TIE),
        _case("need_once", needs=[[_A, _C]], history=dict(git, answer=[_A]), **_TIE),
        _case(
            "need_twice",
            needs=[[_A, _C], [_B, _C]],
            history=dict(git, answer=[_C]),
            **_TIE,
        ),
        _case("need_raised_without_git", needs=[[_A, _C]], history={"holds": []}),
        _case("need_raised_without_history", needs=[[_A, _C]]),
        _case(
            "need_raised_in_batch",
            needs=[[_A, _C]],
            history=dict(git, answer=[_A]),
            outer=True,
        ),
    ]


def _caller_cases() -> list[dict[str, Any]]:
    own = [["F1", "own", "/w/r", True, None]]
    bound = [{"file_id": "F1", "project": "P1", "evidence": "e"}]
    return [
        _case(
            "caller_own_root_file",
            loc=dict(_HERE, files=own),
            project_files=bound,
            **_KNOWN_TABLES,
        ),
        _case(
            "caller_own_root_file_elsewhere",
            loc=dict(_HERE, files=own),
            project_files=[{"file_id": "F1", "project": "P2", "evidence": "e"}],
            **_KNOWN_TABLES,
        ),
        _case(
            "caller_subproject",
            loc=_HERE,
            sub=["P2", ["a sub line"]],
            projects=_projects(_p("P2", parent="P1")),
            **_KNOWN_TABLES,
        ),
        _case("caller_subproject_empty", loc=_HERE, sub=["", []], **_KNOWN_TABLES),
        _case(
            "caller_boundary_in_chain",
            loc=_HERE,
            projects=_projects(_p("P1", parent="B1"), _p("B1", boundary=1, folder=1)),
            **_KNOWN_TABLES,
        ),
        _case(
            "caller_boundary_in_enclosing",
            loc=dict(_HERE, files=[["F9", "ws", "/w", True, None]]),
            projects=_projects(_p("B1", boundary=1, folder=1)),
            project_files=[{"file_id": "F9", "project": "B1", "evidence": "e"}],
            **_KNOWN_TABLES,
        ),
        # ENG-252: a known checkout outside the workspace that assigned its
        # project a tenant keeps that tenant.
        _case(
            "ENG-252",
            loc=_HERE,
            projects=_projects(_p("P1", tenant="W1"), _p("W1", boundary=1, folder=1)),
            **_KNOWN_TABLES,
        ),
        # ENG-281: a sub-project carried into a boundary by a merge resolves
        # with its own tenant where no boundary is in its chain.
        _case(
            "ENG-281",
            loc=_HERE,
            sub=["P2", []],
            projects=_projects(
                _p("P2", parent="P1", tenant="W1"), _p("W1", boundary=1, folder=1)
            ),
            **_KNOWN_TABLES,
        ),
        _case(
            "caller_open_proposals",
            loc=_HERE,
            proposals=[
                _q("Q1", 'bettermemory: "/w/r" one line'),
                _q("Q2", 'bettermemory: "/w/r" one line'),
                _q("Q3", "old line", state="answered"),
            ],
            **_KNOWN_TABLES,
        ),
        _case(
            "caller_open_proposal_restated",
            loc=_HERE,
            proposals=[_q("Q2", "a line not quoted", kind="file_contradiction")],
            **_KNOWN_TABLES,
        ),
        # `_caller` called directly (``caller``) where no rung reaches it
        # so: witness codes out of order, whose sort is `_caller`'s; the
        # caller GLOBAL, whose tenant is not read; an empty proposal, which
        # an open question's id replaces (`proposal or pr.id`).
        _case(
            "caller_direct_witnesses_unsorted",
            loc=_HERE,
            caller={
                "k": "K1",
                "outcome": "ask",
                "witnesses": {"P1": ["R", "Hb", "C"], "P2": ["T", "F"]},
            },
            **_KNOWN_TABLES,
        ),
        _case(
            "caller_direct_global",
            loc=_HERE,
            sub=["global", []],
            caller={"k": "K1", "outcome": "silent"},
            **_KNOWN_TABLES,
        ),
        _case(
            "caller_direct_empty_proposal",
            loc=_HERE,
            caller={"k": "K1", "outcome": "silent", "proposal": ""},
            proposals=[_q("Q1", 'bettermemory: "/w/r" one line')],
            **_KNOWN_TABLES,
        ),
        *_main_file_cases(),
        *_split_cases(),
        *_asked_there_cases(),
    ]


def _asked_there_cases() -> list[dict[str, Any]]:
    """A placeholder's checkout with none of its own questions: the
    first-sight one open on another of its checkouts is named here."""
    here = [
        _k("K1", "P1", object_birth=_BIRTH, token="tok", git_dir="/w/r/.git"),
        _k("K2", "P1", object_inode="77"),
        _k("K3", "P1", object_inode="78"),
        _k("K4", "P2", object_inode="79"),
    ]
    asked = {"kind": "first_sight", "reason": "one_witness", "candidates_json": ["P2"]}
    line = 'bettermemory: "/w/two" one line'
    common = {
        "loc": _HERE,
        "checkout_views": [*_SEEN, _v("K2", "/w/two", 2)],
        "proposals": [
            _q("Q1", line, checkout="K2", **asked),
            _q("Q2", line, checkout="K3", **asked),
            _q("Q3", line, checkout="K4", **asked),
            _q("Q4", line, checkout="K2"),
            _q("Q5", line, checkout="K2", state="answered", **asked),
        ],
    }
    waiting = _projects(_p("P1", provisional="one_witness"))
    return [
        _case("asked_there", projects=waiting, checkouts=here, **common),
        _case("asked_there_alone", projects=waiting, checkouts=here[:1], **common),
        _case("asked_there_settled", checkouts=here, **common),
    ]


def _minted(project: str, reason: str) -> list[str]:
    return ["project_minted", json.dumps({"project": project, "reason": reason})]


def _first(kid: str, project: str) -> list[str]:
    return [
        "checkout_put",
        json.dumps({"checkout": {"id": kid, "project": project}}),
    ]


def _split_cases() -> list[dict[str, Any]]:
    """ENG-441: the store of a new checkout (S) where `project new` split its
    checkouts, or its file names another project than theirs; and what a
    worktree already known reads of the main checkout's project."""
    store = {"common_device": "5", "common_inode": "6", "common_birth": "b"}
    new = {"c": ["5", "6", "b"], "o": ["7", "80", None]}
    inside = {"kind": "linked", "mt": True, "r": "/w/r/wt/x", "cwd": "/w/r/wt/x"}
    inside |= {"g": "/w/r/.git/worktrees/x"}
    main = [["F5", "app", "/w/r", False, None]]
    keyed = [["F5", "app", "/w/r", False, ["1", "50", None]]]
    primary = dict(new, o=["5", "6", "b"], files=main)
    first, second = (
        _k(kid, pid, kind="linked", object_device="7", object_inode=inode, **store)
        for kid, pid, inode in (("K1", "P1", "8"), ("K2", "P2", "9"))
    )
    known = _k(
        "K3",
        "P3",
        object_device="5",
        object_inode="6",
        object_birth="b",
        git_dir="/w/r/.git",
        **store,
    )
    folder = _k(
        "K4",
        "P4",
        kind="folder",
        object_device="1",
        object_inode="50",
        git_dir=None,
    )
    views = {
        "K1": _v("K1", "/w/r/wt/a", 1),
        "K2": _v("K2", "/w/b", 2),
        "K3": _v("K3", "/w/r", 3),
        "K4": _v("K4", "/w/r", 4),
        "K6": _v("K6", "/w/o", 6),
    }

    def tables(*ks: dict[str, Any], **kw: Any) -> dict[str, Any]:
        return {"checkouts": [*ks], "checkout_views": [views[k["id"]] for k in ks]} | kw

    def to(project: str, file_id: str = "F5") -> dict[str, Any]:
        row = {"file_id": file_id, "project": project, "evidence": "e"}
        return {"project_files": [row]}

    other = _k("K6", "P2", object_inode="60", git_dir="/w/o/.git")
    split = _minted("P1", "declared_split")
    ws = {"projects": _projects(_p("P4", folder=1))}
    x = dict(new, files=main) | inside
    here = dict(x, o=["7", "8", None])
    old = tables(first, folder, **ws) | to("P4")
    return [
        # Two projects, with no file bound: a worktree goes with its main
        # checkout. With that one not known, the project `project new` made is
        # followed by none where another is this repository's alone: one of
        # its checkouts began it, and no other repository's is in it.
        *(
            _case(
                f"split_first{note}",
                loc=dict(loc),
                log=[split, *rows],
                **tables(first, second, *more),
            )
            for note, loc, rows, more in (
                ("", primary, [_first("K2", "P2")], []),
                ("_linked", x, [_first("K2", "P2")], []),
                ("_begun_elsewhere", primary, [_first("K8", "P2")], []),
                ("_linked_elsewhere", x, [_first("K8", "P2")], []),
                ("_joined", primary, [_first("K2", "P2")], [other]),
            )
        ),
        _case("split_none", loc=dict(primary), **tables(first, second)),
        _case(
            "split_main_known",
            loc=dict(x, files=[]),
            log=[_minted("P1", "new"), ["project_minted", "[]"]],
            **tables(first, second, known),
        ),
        _case(
            "split_main_itself",
            loc=dict(x, files=[]),
            log=[_minted("P3", "declared_split")],
            **tables(first, known),
        ),
        _case(
            "split_all",
            loc=dict(x, files=[]),
            log=[split, _minted("P3", "declared_split")],
            **tables(first, known),
        ),
        # A repository known only by a worktree split off: its main checkout
        # is decided by the evidence, and another worktree is with it.
        _case("split_only_primary", loc=dict(primary), log=[split], **tables(first)),
        _case(
            "split_only_primary_retired",
            loc=dict(primary),
            log=[split],
            **tables(dict(first, kind="primary", retired=1)),
        ),
        _case(
            "split_only_primary_held",
            loc=dict(primary, h=_A),
            log=[split],
            history={"holds": [_A]},
            project_witnesses=[_w("P2", _A, 1)],
            **tables(first),
        ),
        _case("split_only_linked", loc=dict(x), log=[split], **tables(first)),
        # One that stayed in a project another repository began, first in
        # order, beside one in the repository's own.
        _case(
            "split_none_joined",
            loc=dict(primary),
            log=[_first("K8", "P1"), _first("K2", "P2")],
            **tables(first, second),
        ),
        # A folder project of the file's, with a worktree inside it split off.
        _case(
            "split_inside_folder",
            loc=dict(x, files=keyed),
            log=[split],
            **old,
        ),
        # A checkout moved out of the boundary its own file still names.
        _case(
            "moved_out_of_its_file",
            loc=dict(here, files=[["F6", "x", "/w/r/wt/x", True, None]]),
            projects=_projects(_p("P2", boundary=1, tenant="P2")),
            project_files=[{"file_id": "F6", "project": "P2", "evidence": "e"}],
            **tables(first),
        ),
        # The file names the project of one of the store's checkouts.
        _case(
            "store_file_among_theirs",
            loc=dict(primary, files=main),
            **tables(first, second),
            **to("P2"),
        ),
        # It names one no checkout of the store is in: begun by one of them,
        # by another repository's, by one of a project merged into it, or by
        # none a log row names.
        *(
            _case(
                f"store_file_begun_{note}",
                loc=dict(primary, files=main),
                log=[split, *rows],
                **tables(first),
                **to("P2"),
            )
            for note, rows in (
                ("here", [_first("K1", "P2"), _first("K8", "P2")]),
                ("elsewhere", [_first("K8", "P2"), _first("K1", "P2")]),
                ("merged", [_first("K1", "P6"), _first("K8", "P2")]),
                ("other_project", [_first("K1", "P22"), _first("K1", "P3")]),
                ("unsaid", [["checkout_put", '"P2"'], ["checkout_put", "{}"]]),
            )
        ),
        _case(
            "store_file_begun_joined",
            loc=dict(primary, files=main),
            log=[split, _first("K1", "P2")],
            **tables(first, other),
            **to("P2"),
        ),
        _case(
            "store_main_in_question",
            loc=dict(x),
            projects=_projects(_p("P3", provisional="Q9")),
            **tables(first, known),
        ),
        _case(
            "store_file_begun_main_known",
            loc=dict(x),
            log=[_first("K1", "P2")],
            **tables(first, known),
            **to("P2"),
        ),
        # No birth time on one side: git's pointers tell the store's own
        # checkouts from those of a deleted one that had its inode number.
        *(
            _case(
                f"store_unproven_{note}",
                loc=dict(x, files=main, c=["5", "6", None], t="t9"),
                log=[_minted("P2", "declared_split")],
                states=states,
                **tables(
                    dict(
                        first,
                        common_birth=None,
                        token="t1",
                        git_dir="/w/r/.git/worktrees/a",
                    ),
                    dict(
                        second,
                        common_birth=None,
                        git_dir="/w/r/.git/worktrees/b",
                    ),
                ),
                **to(bound),
            )
            for note, bound, states in (
                ("dead", "P1", {"/w/b": "live"}),
                ("live", "P2", {"/w/b": "live", "/w/r/wt/a": "live"}),
                ("none", "P2", {}),
            )
        ),
        # A folder project made of the file by a nested repository.
        _case(
            "store_file_folder",
            loc=dict(x, files=keyed),
            **tables(second, folder, **ws),
            **to("P4"),
        ),
        _case(
            "store_file_folder_other",
            loc=dict(x, files=main),
            log=[_first("K2", "P4")],
            **tables(second, folder, **ws),
            **to("P4"),
        ),
        # Beside a worktree inside the tree, put in a project of its own.
        _case(
            "store_file_folder_beside",
            loc=dict(x, files=keyed),
            **tables(first, folder, **ws),
            **to("P4"),
        ),
        # The file bound to a tenant, at the first sight of a worktree.
        _case(
            "main_tenant_joins",
            loc=dict(x, h=_A, c=None),
            history={"holds": [_A]},
            projects=_projects(_p("P2", boundary=1, tenant="P2")),
            project_witnesses=[_w("P1", _A, 1), _w("P2", _A, 2)],
            **to("P2"),
        ),
        _case(
            "main_tenant_new",
            loc=dict(x, c=None),
            projects=_projects(_p("P2", boundary=1, tenant="P2")),
            **to("P2"),
        ),
        _case(
            "main_tenant_own_file",
            loc=dict(x, c=None, files=[["F6", "x", "/w/r/wt/x", False, None], *main]),
            projects=_projects(_p("P2", boundary=1, tenant="P2")),
            project_files=[
                {"file_id": "F5", "project": "P2", "evidence": "e"},
                {"file_id": "F6", "project": "P3", "evidence": "e"},
            ],
        ),
        # The main checkout's file bound to its project, from a worktree
        # split off; and from one split off with the main checkout not known.
        _case("main_file_to_main", loc=dict(here), **tables(first, known)),
        _case("main_file_split_off", loc=dict(here), log=[split], **tables(first)),
        # A store an earlier client split: the worktree reads the folder
        # project the file made, unless `project new` or a tenant parts them.
        _case("split_before", loc=dict(here, files=keyed), **old),
        _case("split_before_other_folder", loc=dict(here, files=main), **old),
        _case("split_before_declared", loc=dict(here, files=keyed), log=[split], **old),
        _case(
            "split_before_rekeyed",
            loc=dict(here),
            **tables(first, dict(known, project="P4"), **ws),
            **to("P4"),
        ),
        _case(
            "split_before_tenants",
            loc=dict(here, files=keyed),
            **old
            | {"projects": _projects(_p("P4", folder=1, boundary=1, tenant="P4"))},
        ),
        _case(
            "split_before_no_folder",
            loc=dict(here),
            **tables(first, known),
            **to("P3"),
        ),
        # A project in the tenant that a file passed over inside the main
        # tree makes keeps it, whatever boundary lies further out.
        *(
            _case(
                f"passed_wall_{note}",
                loc=dict(
                    here,
                    files=[
                        ["F5", "app", folder, True, None],
                        ["F7", "ws", "/w", True, None],
                    ],
                ),
                projects=_projects(
                    _p("P1", tenant=tenant),
                    _p("P2", boundary=1, tenant="P2"),
                    _p("P3", boundary=1, tenant="P3", folder=1),
                ),
                project_files=[
                    {"file_id": "F5", "project": "P2", "evidence": "e"},
                    {"file_id": "F7", "project": "P3", "evidence": "e"},
                ],
                **tables(first),
            )
            for note, folder, tenant in (
                ("main", "/w/r", "P2"),
                ("part", "/w/r/wt", "P2"),
                ("other", "/w/r", "P4"),
                ("none", "/w/r", None),
            )
        ),
        # A flag added to the main checkout's file, seen from the worktree.
        _case(
            "main_file_flag_added",
            loc=dict(here, files=[["F5", "app", "/w/r", True, None]]),
            **tables(first),
            **to("P1"),
        ),
    ]


def _main_file_cases() -> list[dict[str, Any]]:
    """ENG-441: the project file of the main working tree around a linked
    worktree, bound to none yet, is bound to the worktree's project; to a
    project still in question at first sight only, and to none where the
    repository's checkouts are in two projects. A file declaring a boundary
    keeps every known project out at first sight. A main working tree known
    as a folder only is joined by its object and file."""
    at = {
        "kind": "linked",
        "r": "/w/r/wt/x",
        "cwd": "/w/r/wt/x",
        "g": "/w/r/.git/worktrees/x",
        "mt": True,
    }
    main = [["F5", "app", "/w/r", False, None]]
    tenant = [["F5", "app", "/w/r", True, None]]
    keyed = [["F5", "app", "/w/r", False, ["1", "50", None]]]
    stored = at | {"c": ["5", "6", "b"], "o": ["7", "8", None]}
    known = {
        "checkouts": [dict(_KNOWN, kind="linked", git_dir="/w/r/.git/worktrees/x")],
        "checkout_views": [_v("K1", "/w/r/wt/x", 1)],
    }
    asks: dict[str, Any] = {
        "keys": ["up"],
        "project_remotes": [{"project": "P2", "remote_key": "up"}],
    }
    held: dict[str, Any] = asks | {
        "history": {"holds": [_A]},
        "project_witnesses": [_w("P2", _A, 1)],
    }
    asked = _projects(_p("P1", provisional="Q9"))
    store = {"common_device": "5", "common_inode": "6", "common_birth": "b"}
    split = {
        "checkouts": [
            _k("K1", "P1", kind="linked", object_device="7", object_inode="8", **store),
            _k("K2", "P2", kind="linked", object_device="7", object_inode="9", **store),
        ],
        "checkout_views": [_v("K1", "/w/r/wt/x", 1), _v("K2", "/w/r/wt/y", 2)],
    }
    folder = {
        "projects": _projects(_p("P4", folder=1)),
        "project_files": [{"file_id": "F5", "project": "P4", "evidence": "e"}],
        "checkouts": [
            _k(
                "K4",
                "P4",
                kind="folder",
                object_device="1",
                object_inode="50",
                git_dir=None,
            )
        ],
        "checkout_views": [_v("K4", "/w/r", 1)],
    }
    own = [["F1", "app", "/w/r", True, None]]
    to_p2 = [{"file_id": "F1", "project": "P2", "evidence": "e"}]
    return [
        _case("main_file_new", loc=dict(at, h=_A, files=main), history={"holds": []}),
        _case(
            "main_file_new_boundary",
            loc=dict(at, h=_A, files=tenant),
            history={"holds": []},
        ),
        _case("main_file_first_sight_asks", loc=dict(at, files=main), **asks),
        _case("main_file_first_sight_joins", loc=dict(at, h=_A, files=main), **held),
        _case("main_file_known", loc=dict(at, files=main) | _HERE, **known),
        _case("main_file_known_boundary", loc=dict(at, files=tenant) | _HERE, **known),
        _case(
            "main_file_known_in_question",
            loc=dict(at, files=main) | _HERE,
            projects=asked,
            **known,
        ),
        _case(
            "main_file_bound_elsewhere",
            loc=dict(at, files=main) | _HERE,
            project_files=[{"file_id": "F5", "project": "P2", "evidence": "e"}],
            **known,
        ),
        _case(
            "main_file_other_repository",
            loc=dict(at, files=main, g="/w/q/.git/worktrees/x") | _HERE,
            **known,
        ),
        _case(
            "main_file_bare_dotgit",
            loc=dict(at, files=main, mt=False) | _HERE,
            **known,
        ),
        _case("main_file_store_split", loc=dict(stored, files=main), **split),
        _case(
            "main_file_store_whole",
            loc=dict(stored, files=main),
            projects=_projects(_p("P2", merged_into="P1")),
            **split,
        ),
        # A boundary declared before the first match, in the main tree's
        # file and in the repository's own; once bound it is a tenant's.
        _case("declared_boundary_worktree", loc=dict(at, h=_A, files=tenant), **held),
        _case("declared_boundary_primary", loc={"h": _A, "files": own}, **held),
        _case("declared_boundary_asks_none", loc={"files": own}, **asks),
        _case(
            "declared_boundary_bound",
            loc={"h": _A, "files": own},
            project_files=to_p2,
            **held,
        ),
        _case("main_folder", loc=dict(stored, files=keyed), **folder),
        _case(
            "main_folder_other_object",
            loc=dict(stored, files=[["F5", "app", "/w/r", False, ["1", "51", None]]]),
            **folder,
        ),
        _case("main_folder_no_object", loc=dict(stored, files=main), **folder),
        _case(
            "main_folder_bound_elsewhere",
            loc=dict(stored, files=keyed),
            **folder
            | {"project_files": [{"file_id": "F5", "project": "P2", "evidence": "e"}]},
        ),
        _case(
            "main_folder_bare_dotgit", loc=dict(stored, files=keyed, mt=False), **folder
        ),
    ]


# -- the drawn locations ----------------------------------------------------------------


def _drawn(rng: _Lcg) -> dict[str, Any]:
    """One location drawn as the Rust test draws it."""
    pool = ["P1", "P2", "P3"]
    loc: dict[str, Any] = {}
    loc["st"] = ["repo", "repo", "repo", "outside", "indeterminate"][rng.next(5)]
    loc["ev"] = rng.next(4) == 0
    loc["d"] = ["", "HEAD", "x"][rng.next(3)]
    if rng.next(2):
        loc["h"] = _A
    loc["t"] = [None, "tok", "other"][rng.next(3)]
    loc["o"] = [[_D, _I, None], _BORN, None][rng.next(3)]
    if rng.next(3) == 0:
        loc["r"] = None
        loc["cwd"] = "/w/c"
    files = []
    if rng.next(2):
        files.append(["F9", "ws", "/w", rng.next(2) == 1, None])
    if rng.next(2):
        files.append(["F1", "own", "/w/r", rng.next(2) == 1, None])
    loc["files"] = files
    checkouts: list[Any] = []
    views: list[Any] = []
    if rng.next(2):
        checkouts.append(
            _k(
                "K1",
                pool[rng.next(3)],
                object_birth=[None, _BIRTH][rng.next(2)],
                token=[None, "tok"][rng.next(2)],
            )
        )
        views.append(_v("K1", "/w/r", 1))
    project_files = []
    if rng.next(2):
        project_files.append(
            {"file_id": "F1", "project": pool[rng.next(3)], "evidence": "e"}
        )
    projects = [
        _p(
            p,
            parent=[None, "P3"][rng.next(2)] if p != "P3" else None,
            tenant=[None, "W1"][rng.next(2)],
            boundary=int(rng.next(4) == 0),
        )
        for p in pool
    ]
    proposals = []
    if checkouts and rng.next(2):
        proposals.append(_q("Q1", 'bettermemory: "/w/r" one line'))
    witnesses = []
    if rng.next(2):
        witnesses.append(_w(pool[rng.next(3)], _A, 1))
    history: Any = None
    if rng.next(2):
        history = {"holds": [_A] if rng.next(2) else []}
    sub = None
    if rng.next(3) == 0:
        sub = [pool[rng.next(3)], ["sub"]]
    return {
        "n": "drawn",
        "tables": {
            "projects": projects,
            "project_witnesses": witnesses,
            "project_files": project_files,
            "checkouts": checkouts,
            "checkout_views": views,
            "proposals": proposals,
        },
        "loc": loc,
        "history": history,
        "sub": sub,
        "strict": rng.next(2) == 1,
        "outer": rng.next(5) == 0,
    }


def _digest_row(wired: bool = False) -> dict[str, Any]:
    rng = _Lcg(_SEED)
    answers = []
    for _ in range(_DRAWS):
        got = _run(_drawn(rng), wired)
        answers.append([got["o"], got["calls"]])
    text = json.dumps(answers, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
    return {
        "n": "drawn",
        "seed": _SEED,
        "count": _DRAWS,
        "sha256": hashlib.sha256(text.encode()).hexdigest(),
    }


def _rows() -> list[Any]:
    """Every row past the header, made in this process."""
    cases = [*_ladder_cases(), *_repository_cases(), *_need_cases(), *_caller_cases()]
    return [*[_z(_run(c)) for c in cases], _digest_row()]


_GH, _FULL = "gh:a/b", "https://h/a/b"


def _wired_cases() -> list[dict[str, Any]]:
    """Cases only the reference's own rungs answer: an alias clone's
    project joined (`rejoin`, and `planned` before the transaction), and
    a nested project file (`_subproject`)."""
    alias: dict[str, Any] = {
        "checkouts": [
            dict(_KNOWN, remotes_json=[_GH]),
            _k("K2", "P2", object_device="9", token="tok2", remotes_json=[_FULL]),
        ],
        "checkout_views": [*_SEEN, _v("K2", "/w/full", 1)],
        "project_remotes": [
            {"project": "P1", "remote_key": _GH},
            {"project": "P1", "remote_key": _FULL},
            {"project": "P2", "remote_key": _FULL},
        ],
        "project_witnesses": [_w("P2", _A, 1)],
        "log": [_mint("P1"), _put("K1", "P1", (_GH,))],
        "keys": [_GH, _FULL],
        "alias": [_GH],
        "states": {"/w/r": "live", "/w/full": "live"},
    }
    held = {"holds": [_A]}
    left: dict[str, Any] = {
        # P1 is what 8.x left at one address: no checkout but gone ones.
        "checkouts": [
            _k("K1", "P1", object_device="8", legacy=1, remotes_json=[_FULL]),
            _k("K2", "P1", object_device="9", legacy=1, remotes_json=[]),
        ],
        "project_remotes": [{"project": "P1", "remote_key": _FULL}],
        "keys": [_FULL],
    }
    lived = [left["checkouts"][0], dict(left["checkouts"][1], legacy=0)]
    twice = [left["checkouts"][0], dict(left["checkouts"][1], project="P2")]
    twice[1]["remotes_json"] = [_GH, _FULL]
    # Beside P2, a project seen here since that holds the caller's commit.
    known = _k("K2", "P2", object_device="9", token="tok2", remotes_json=[_FULL])
    beside = {
        **left,
        "checkouts": [left["checkouts"][0], known],
        "project_remotes": [{"project": p, "remote_key": _FULL} for p in ("P1", "P2")],
        "project_witnesses": [_w("P2", _A, 1)],
    }
    forked = {
        **beside,
        "checkouts": [left["checkouts"][0], dict(known, remotes_json=[_GH, _FULL])],
    }

    def told(qid: str, **kw: Any) -> dict[str, Any]:
        ask = {
            "checkout": "K2",
            "kind": "legacy",
            "reason": "legacy_no_live_checkout",
            "candidates_json": ["P2"],
            "evidence_json": {"unresolved_project": "P1", "beside": True},
        }
        return _q(qid, "a line", **(ask | kw))

    separate = {
        "state": "answered",
        "answer": "new",
        "answered_by": "declaration:user",
        "evidence_json": {"unresolved_project": "P1", "beside": False},
    }
    asked = {
        "kind": "first_sight",
        "reason": "one_witness",
        "candidates_json": ["P3", "P1"],
        "evidence_json": {},
    }

    def back(remotes: list[str]) -> dict[str, Any]:
        live = dict(known, project="P1", remotes_json=remotes)
        return {
            **left,
            "checkouts": [left["checkouts"][0], live],
            "project_witnesses": [_w("P1", _A, 1)],
            "keys": [_GH, _FULL],
            "others": [_FULL],
        }

    gone = left["checkouts"][0]
    here = dict(_KNOWN, id="K2", project="P2", remotes_json=[_GH])
    seen = dict(_HERE)
    telling = {
        **left,
        "checkouts": [gone, dict(known, remotes_json=[_GH])],
        "project_remotes": [
            {"project": "P1", "remote_key": _FULL},
            {"project": "P2", "remote_key": _GH},
        ],
        "project_witnesses": [_w("P2", _A, 1)],
        "homes": [
            {
                "record_id": rid,
                "kind": kind,
                "project": "P1",
                "checkout": None,
                "rule": "migration:remote_no_live_checkout",
            }
            for rid, kind in (("m1", "memory"), ("m2", "memory"), ("e1", "episode"))
        ],
        "keys": [_GH, _FULL],
        "others": [_FULL],
    }
    nested = [
        ["F2", "sub", "/w/r/sub", False, None],
        ["F1", "root", "/w/r", False, None],
    ]
    below = dict(_HERE, cwd="/w/r/sub", files=nested)
    through = next(
        c for c in _ladder_cases() if c["n"] == "folder_declared_through_spelling"
    )
    return [
        # an exchange's `declared` map takes the folder read, and a folder
        # it holds is not read again
        dict(through, n="declared_takes_the_read", declared={"/w/x": None}),
        dict(through, n="declared_held", declared={"/w/real": "/w/link"}),
        dict(through, n="declared_held_unread", declared={"/w/real": None}),
        _case(
            "alias_rejoined_in_tenant",
            loc=dict(_HERE, files=[["F9", "ws", "/w", True, None]]),
            history=held,
            projects=_projects(
                _p("P1", tenant="B1"),
                _p("P2", tenant="B1"),
                _p("B1", boundary=1, folder=1),
            ),
            project_files=[{"file_id": "F9", "project": "B1", "evidence": "e"}],
            **alias,
        ),
        _case("alias_rejoined", loc=_HERE, history=held, **alias),
        # A: at its main address, joined on that alone; by another remote,
        # asked about; with a live checkout, a remote like any other.
        _case("left_at_main", loc={"h": _B}, history=held, **left),
        _case("left_at_main_strict", loc={"h": _B}, history=held, strict=True, **left),
        _case("left_at_main_unborn", loc={}, **left),
        _case(
            "left_at_other",
            loc={"h": _B},
            history=held,
            **{**left, "keys": [_GH, _FULL], "others": [_FULL]},
        ),
        _case("left_no_remote", loc={"h": _B}, history=held, **{**left, "keys": []}),
        _case(
            "left_lives", loc={"h": _B}, history=held, **{**left, "checkouts": lived}
        ),
        _case(
            "left_twice", loc={"h": _B}, history=held, **{**left, "checkouts": twice}
        ),
        _case(
            "left_merged",
            loc={"h": _B},
            history=held,
            projects=_projects(_p("P1", merged_into="P3")),
            **left,
        ),
        # Against a project seen here since: at the address too, it is the
        # repository's; at another one, by a question that says so, it does
        # not count; and where nothing says which, the caller is asked.
        _case("left_beside_its_own", loc=_HERE, history=held, **beside),
        _case("left_beside_a_fork", loc={"h": _A}, history=held, **forked),
        *(
            _case(
                f"left_beside_{n}",
                loc={"h": _A},
                history=held,
                proposals=[told("Q1", **kw)],
                **forked,
            )
            for n, kw in (
                ("read", {}),
                ("unread", {"evidence_json": {"unresolved_project": "P1"}}),
                ("separate", separate),
                (
                    "separate_by_rule",
                    separate | {"answered_by": "rule:legacy_separate"},
                ),
                ("joined", separate | {"answer": "join:P2"}),
                ("another", {"candidates_json": ["P3"]}),
                ("of_another", {"evidence_json": {"unresolved_project": "P3"}}),
                ("no_evidence", {"evidence_json": {}}),
                ("unresolved", {"reason": "unresolved_location"}),
                ("asked", asked),
                (
                    "asked_apart",
                    asked | {"evidence_json": {"P3": ["R"], "P1": ["H", "R"]}},
                ),
                ("asked_there", asked | {"evidence_json": {"P1": ["A", "R"]}}),
                ("asked_elsewhere", asked | {"candidates_json": ["P3"]}),
                ("asked_nowhere", asked | {"checkout": None}),
                ("import", {"kind": "import"}),
            )
        ),
        _case(
            "left_beside_away",
            loc={"h": _A},
            history=held,
            **{
                **beside,
                "checkouts": [
                    left["checkouts"][0],
                    dict(known, remotes_json=["https://h/z/z"]),
                ],
            },
        ),
        # What 8.x left has a live checkout again: a fork of it is asked all
        # the same, but for a clone with the very remotes of a live one.
        *(
            _case(f"left_back{n}", loc={"h": _A}, history=held, **back(remotes))
            for n, remotes in (
                ("", [_FULL]),
                ("_same", [_GH, _FULL]),
                ("_main", [_GH]),
                ("_none", []),
            )
        ),
        # Kept apart at an address the caller names: said, once.
        *(
            _case(f"left_told{n}", loc=loc, history=held, **{**telling, **kw})
            for n, loc, kw in (
                ("", {"h": _A}, {}),
                ("_seen", seen, {"checkouts": [gone, here]}),
                (
                    "_seen_before",
                    seen,
                    {"checkouts": [gone, dict(here, remotes_json=[_GH, _FULL])]},
                ),
                ("_no_records", {"h": _A}, {"homes": []}),
                ("_asked", {"h": _A}, {"proposals": [told("Q1")]}),
                (
                    "_closed_by_rule",
                    {"h": _A},
                    {
                        "proposals": [
                            told(
                                "Q1", **separate | {"answered_by": "rule:legacy_found"}
                            )
                        ]
                    },
                ),
                ("_no_folder", {"h": _A}, {"checkouts": [here]}),
                (
                    "_seen_folder",
                    {"h": _A},
                    {"checkout_views": [_v("K1", "/gone/client", 1)]},
                ),
                (
                    "_another_tenant",
                    {"h": _A},
                    {
                        "projects": _projects(
                            _p("P1", tenant="B1"), _p("B1", boundary=1, folder=1)
                        )
                    },
                ),
            )
        ),
        _case(
            "left_beside_history",
            loc={"h": _A},
            history=held,
            project_witnesses=[_w("P2", _A, 1)],
            **left,
        ),
        _case("alias_rejoined_strict", loc=_HERE, history=held, strict=True, **alias),
        _case("alias_no_history", loc=_HERE, **alias),
        _case("alias_commit_not_held", loc=_HERE, history={"holds": []}, **alias),
        _case("alias_not_an_alias", loc=_HERE, history=held, **{**alias, "alias": []}),
        _case(
            "alias_question_open",
            loc=_HERE,
            history=held,
            proposals=[_q("Q1", 'bettermemory: "/w/r" one line')],
            **alias,
        ),
        _case(
            "alias_first_sight",
            loc={"h": _A},
            history=held,
            **{
                **alias,
                "checkouts": alias["checkouts"][1:],
                "checkout_views": alias["checkout_views"][1:],
            },
        ),
        _case("alias_in_batch", loc=_HERE, history=held, outer=True, **alias),
        _case("alias_store_fails", loc=_HERE, history=held, fail=["put", 2], **alias),
        _case("nested_file_new", loc=below, **_KNOWN_TABLES),
        _case(
            "nested_file_bound",
            loc=below,
            projects=_projects(_p("P2", parent="P1")),
            project_files=[{"file_id": "F2", "project": "P2", "evidence": "e"}],
            **_KNOWN_TABLES,
        ),
        _case(
            "nested_file_bound_elsewhere",
            loc=below,
            project_files=[{"file_id": "F2", "project": "P3", "evidence": "e"}],
            **_KNOWN_TABLES,
        ),
        _case(
            "nested_file_and_alias",
            loc=below,
            history=held,
            **alias,
        ),
    ]


def _wired_rows() -> list[Any]:
    """The same cases with every rung the reference's own."""
    cases = [
        *_ladder_cases(),
        *_repository_cases(),
        *_need_cases(),
        *_caller_cases(),
        *_wired_cases(),
    ]
    return [*[_z(_run(c, True)) for c in cases], _digest_row(True)]


def generate() -> dict[str, bytes]:
    child = (
        "from tests.contract.gen_membership_resolve import _rows, _wired_rows; "
        "import json; print(json.dumps([_rows(), _wired_rows()]))"
    )
    output = subprocess.check_output(
        [sys.executable, "-c", child],
        cwd=Path(__file__).resolve().parents[2],
        env={**os.environ, "PYTHONHASHSEED": _HASH_SEED},
        text=True,
    )
    header = {"n": "header", "base": _bases(), "hash_seed": _HASH_SEED}
    rows, wired = json.loads(output)
    return {
        "membership_resolve.jsonl": jsonl([header, *rows]),
        "membership_wired.jsonl": jsonl([header, *wired]),
    }
