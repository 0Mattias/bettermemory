"""Fixtures: rungs 4 to 6 at a first sighting (``membership_sight.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership/sight.rs``. This pins
`_first_sight` and `_join` of `membership_resolve` over the real
`Membership` on a recording store (`_SightStub`, the store of
`gen_membership_shared_heal` whose ``membership_log`` filters the case's
rows by kinds, ``since_seq`` and checkout as `Store.membership_log`
does), with `_ask`, `_new`, `_content_candidates`, `_observe` and
`_caller` replaced by stubs that log their arguments and answer fixed
values, and the history a stub reader that logs each read.

A case holds ``f`` (``first`` or ``join``), ``tables``, ``log`` (the
membership log rows), ``fail`` (``[method, n]``: the n-th store call of
that method raises), ``loc`` (a sighting as `gen_membership_ladder`
spells it), ``keys`` (the remote keys in the order iterated),
``shallow``, ``states`` (a view's liveness by path, else ``gone``),
``history`` (the stub reader's answers: ``holds``, ``objects``, ``fp``,
``parents``, ``reach``, ``bounded``; ``git`` makes it an
`IndependentReader`), ``ancestry`` (the model's git readings, ``[commits,
answer]`` pairs), ``order`` (the held commits, each commit's projects and
each fingerprint's projects in the order this process iterated their
sets), ``enclosing``,
``tenant``, ``strict``, ``content`` (`_content_candidates`' answer) and,
for ``join``, ``pid``, ``cands`` and ``rekey`` (the tally) and
``witnesses``. It records ``o`` (``[outcome, project, checkout, rule,
superseded]``, ``{"need": commits}`` for `NeedIndependent`, or
``{"raised": [class, text]}``) and ``calls``: the store, reader and stub
calls in order. A stub's checkout is logged as ``[id, project, kind,
object, common object, git directory]``.

The cases are made in a child process whose ``PYTHONHASHSEED`` is fixed:
the held commits and the projects of a commit or a fingerprint are sets,
whose order
reaches the witnesses' order, so ``order`` records it and the native
build reads the sets in that order. The drawn row pins 1,000 sightings
drawn by `_Lcg` from ``seed`` (at most one held commit each, so no set
order reaches them): ``count`` and the SHA-256 of their answers and calls
in order. Not gated: every path and name is ASCII, no file system is
read, and nothing nests near the recursion limit.
"""

from __future__ import annotations

import dataclasses
import hashlib
import json
import os
import subprocess
import sys
from collections import defaultdict
from pathlib import Path
from typing import Any

from bettermemory import membership as mm
from bettermemory import membership_resolve as mr
from bettermemory.log import LogRow
from bettermemory.membership_records import NeedIndependent, Resolution
from bettermemory.membership_rows import _Tally

from ._common import jsonl
from .gen_membership_core import _now, _raised, _spelled
from .gen_membership_ladder import _bases, _k, _loc, _p, _v, _z
from .gen_membership_rows import _Lcg, enc
from .gen_membership_shared_heal import _LogStub
from .gen_membership_tally import _Objects
from .gen_membership_views import _w

_SEED = 20261207
_DRAWS = 1000
_HASH_SEED = "1"
_A, _B, _C = "a" * 40, "b" * 40, "c" * 40


class _SightStub(_LogStub):
    """The case's log rows as `Store.membership_log` reads them: only
    `kinds`, after `since_seq`, naming `checkout`."""

    def membership_log(
        self, kinds: Any = None, *, since_seq: int = 0, checkout: Any = None
    ) -> list[Any]:
        self._note("log", None if kinds is None else list(kinds), checkout)
        out = []
        for i, (kind, payload) in enumerate(self.log_rows):
            if i + 1 <= since_seq or (kinds is not None and kind not in kinds):
                continue
            if checkout is not None:
                try:
                    named = json.loads(payload).get("checkout")
                except (ValueError, AttributeError):
                    named = None
                if named != checkout:
                    continue
            out.append(LogRow(i + 1, "t", None, kind, payload, "", ""))
        return out


class _GitReader(_Objects):
    def independent(self, commits: Any) -> Any:
        raise AssertionError("the model reads git's answer from its ancestry")


def _key(k: Any) -> Any:
    return None if k is None else [k.device, k.inode, k.birth]


def _kv(k: Any) -> list[Any]:
    return [
        k.id,
        k.project,
        k.kind,
        _key(k.object_key),
        _key(k.common_object_key),
        k.git_dir,
    ]


def _wit(w: Any) -> list[Any]:
    return [[p, list(c)] for p, c in w.items()]


def _rungs(m: Any, log: list[Any], case: dict[str, Any]) -> None:
    def ask(
        loc: Any,
        pids: Any,
        witnesses: Any,
        reason: str,
        evidence: str,
        enclosing: Any,
        tenant: Any,
        lines: Any,
    ) -> Any:
        log.append(
            [
                "ask",
                list(pids),
                _wit(witnesses),
                reason,
                evidence,
                list(enclosing),
                tenant,
                list(lines),
            ]
        )
        return Resolution("ask", None, None, "ask:" + reason)

    def new(loc: Any, enclosing: Any, tenant: Any, lines: Any, apart: Any) -> Any:
        log.append(["new", list(enclosing), tenant, list(lines), list(apart)])
        return Resolution("new", None, None, "new")

    def content(loc: Any, tenant: Any) -> Any:
        log.append(["content", tenant])
        return list(case.get("content", []))

    def observe(
        k: Any, loc: Any, tenant: Any, *, first: bool = False, strict: bool = False
    ) -> Any:
        log.append(["observe", _kv(k), tenant, first, strict])
        return k, ["observed " + k.id]

    def caller(
        k: Any,
        loc: Any,
        rule: str,
        outcome: str,
        enclosing: Any,
        tenant: Any,
        lines: Any = (),
        *,
        proposal: Any = None,
        candidates: Any = (),
        witnesses: Any = None,
    ) -> Any:
        log.append(
            [
                "caller",
                _kv(k),
                rule,
                outcome,
                list(enclosing),
                tenant,
                list(lines),
                proposal,
                list(candidates),
                None if witnesses is None else _wit(witnesses),
            ]
        )
        return Resolution(outcome, k.project, k.id, rule)

    m._ask = ask
    m._new = new
    m._content_candidates = content
    m._observe = observe
    m._caller = caller


def _location(case: dict[str, Any], reader: Any) -> Any:
    return dataclasses.replace(
        _loc(case.get("loc", {})),
        remote_keys=tuple(case.get("keys", [])),
        shallow=case.get("shallow", False),
        history=reader,
    )


def _observed(case: dict[str, Any]) -> Any:
    """The held commits in the order `_held` iterates them here, each
    commit's projects in the order of its set, built as `_held` builds
    them, and each fingerprint's projects in the order of its set, built
    as `_rewritten` builds them."""
    spec = case.get("history")
    loc = _location(case, None if spec is None else _Objects(spec, []))
    if spec is None or not loc.born:
        return None
    fresh = mm.Membership(_SightStub(case.get("tables", {}), []), "M1")  # type: ignore[arg-type]
    index: dict[str, set[str]] = defaultdict(set)
    by_fp: dict[str, set[str]] = defaultdict(set)
    for row in fresh._witness_rows():
        pid = fresh._canon(str(row["project"]))
        index[str(row["commit_id"]).lower()].add(pid)
        if row["fingerprint"]:
            by_fp[str(row["fingerprint"])].add(pid)
    commits = list(mm.Membership._holds(loc, sorted(index)))
    return {
        "commits": commits,
        "projects_by_commit": {c: list(index[c]) for c in commits if c in index},
        "projects_by_fingerprint": {f: list(by_fp[f]) for f in sorted(by_fp)},
    }


def _run(case: dict[str, Any]) -> dict[str, Any]:
    stub = _SightStub(case.get("tables", {}), case.get("log", []))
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
    if "ancestry" in case:
        m._ancestry = {
            tuple(c): None if a is None else frozenset(a) for c, a in case["ancestry"]
        }
    _rungs(m, stub.log, case)
    spec = case.get("history")
    reader = None
    if spec is not None:
        reader = (_GitReader if spec.get("git") else _Objects)(spec, stub.log)
    loc = _location(case, reader)
    out = dict(case)
    order = _observed(case)
    if order is not None:
        out["order"] = order
    out["tables"] = _spelled(case.get("tables", {}))
    enclosing = list(case.get("enclosing", []))
    tenant = case.get("tenant")
    try:
        if case["f"] == "first":
            res, sup = mr._first_sight(
                m, loc, enclosing, tenant, case.get("strict", False)
            )
        else:
            t = _Tally(
                cands={p: set(c) for p, c in case["cands"]},
                rekey=dict(case.get("rekey", [])),
            )
            res = mr._join(
                m,
                loc,
                case["pid"],
                t,
                {p: list(c) for p, c in case["witnesses"]},
                enclosing,
                tenant,
                list(case.get("lines", [])),
            )
            sup = None
        out["o"] = enc([res.outcome, res.project, res.checkout, res.rule, sup])
    except NeedIndependent as e:
        out["o"] = {"need": list(e.commits)}
    except Exception as e:  # noqa: BLE001
        out["o"] = _raised(e)
    out["calls"] = enc(stub.log)
    return out


# -- the cases --------------------------------------------------------------------------

_BORN = {"h": "h"}


def _projects(*extra: Any) -> list[Any]:
    return [_p(p) for p in ("P", "Q", "S")] + list(extra)


def _rem(*pids: str, key: str = "up") -> list[Any]:
    return [{"project": p, "remote_key": key} for p in pids]


def _file(pid: str) -> dict[str, Any]:
    return {"file_id": "F1", "project": pid, "evidence": "e"}


_FILES = [["F1", "n", "/w/r", False, None]]


def _first(**kw: Any) -> dict[str, Any]:
    tables = {"projects": _projects()}
    for t in (
        "project_remotes",
        "project_witnesses",
        "project_files",
        "project_blobs",
        "declared_remotes",
        "checkouts",
        "checkout_views",
    ):
        if t in kw:
            tables[t] = kw.pop(t)
    if "projects" in kw:
        tables["projects"] = kw.pop("projects")
    return {"f": "first", "tables": tables, **kw}


#: The re-key cases: the location's object, the recorded one, strict.
_REKEYS: list[tuple[Any, list[Any], bool]] = [
    (["16777220", "123", None], ["1", "100", None], False),
    (None, ["1", "100", None], True),
    (["16777220", "123", None], [None, None, None], False),
    (["16777220", "123", None], ["16777220", "123", None], False),
    (["16777220", "123", "b2"], ["16777220", "123", "b1"], False),
    (["1", "100", "b2"], ["1", "100", "b1"], False),
]


def _first_cases() -> list[dict[str, Any]]:
    held_pq = {"project_witnesses": [_w("P", _A, 1), _w("Q", _B, 2)]}
    tie = dict(
        loc=_BORN,
        keys=["up"],
        project_remotes=_rem("P", "Q"),
        **held_pq,
    )
    carrier = {
        "checkouts": [_k("K5", "Q", token="tok1")],
        "checkout_views": [_v("K5", "/w/q", 1)],
    }
    return [
        # Rung 6: nothing, then nothing but a project across a boundary.
        _first(),
        _first(
            projects=_projects(_p("X", tenant="away")),
            project_remotes=_rem("X"),
            keys=["up"],
            enclosing=["E1", "E2"],
        ),
        _first(
            projects=_projects(_p("X", tenant="away")),
            project_remotes=_rem("X"),
            keys=["up"],
            loc={"r": None, "cwd": "/w/c"},
        ),
        _first(
            projects=_projects(_p("X", tenant="away")),
            project_remotes=_rem("X"),
            keys=["up"],
            loc={"r": "", "cwd": "/w/c"},
        ),
        # Across the boundary the repository's own file declares: the line
        # says it starts empty and names the command, and rung 6 is told.
        _first(
            projects=_projects(_p("X")),
            project_remotes=_rem("X"),
            keys=["up"],
            loc={"files": [["F1", "app", "/w/r", True, None]]},
        ),
        # One of its checkouts was last seen in that folder, and another
        # elsewhere: the first project is a candidate as ever, X is not.
        _first(
            projects=_projects(_p("Q"), _p("X")),
            project_remotes=[*_rem("Q"), *_rem("X")],
            keys=["up"],
            loc={"files": [["F1", "app", "/w/r", True, None]]},
            checkouts=[_k("K5", "Q"), _k("K6", "X")],
            checkout_views=[_v("K5", "/w/r/old", 1), _v("K6", "/w/x", 2)],
        ),
        # Neither a clone that stood in the folder and was seen elsewhere
        # since, nor a worktree beside of a repository that was there, is in
        # it: the recorded git directory is the one of the first sight.
        *(
            _first(
                projects=_projects(_p("Q")),
                project_remotes=_rem("Q"),
                keys=["up"],
                loc={"files": [["F1", "app", "/w/r", True, None]]},
                checkouts=[_k("K5", "Q", git_dir=git_dir)],
                checkout_views=views,
            )
            for git_dir, views in (
                ("/w/r/.git", [_v("K5", "/w/r", 1), _v("K5", "/w/moved", 2)]),
                ("/w/r/.git/worktrees/t", [_v("K5", "/w/t", 1)]),
            )
        ),
        # Projects across a boundary that share one fingerprint: named in
        # the order of the fingerprint's set.
        _first(
            projects=_projects(
                *[_p(p, tenant="away") for p in ("X1", "X2", "X3", "X4")]
            ),
            project_witnesses=[
                _w(p, c * 40, i + 1, "fp2")
                for i, (p, c) in enumerate(zip(("X1", "X2", "X3", "X4"), "defa"))
            ],
            loc=_BORN,
            history={"fp": {"h": "fp2"}},
        ),
        # One witness, then two.
        _first(project_remotes=_rem("P"), keys=["up"]),
        _first(
            project_remotes=_rem("P"),
            keys=["up"],
            loc=_BORN,
            history={"holds": [_B]},
            project_witnesses=[_w("Q", _B, 1)],
        ),
        # One strong: joined, a weak one beside it.
        _first(
            project_remotes=_rem("P", "Q"),
            keys=["up"],
            loc=_BORN,
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1)],
            enclosing=["E1"],
        ),
        _first(
            projects=[_p(p, tenant="ten") for p in ("P", "Q")] + [_p("X")],
            project_remotes=_rem("P", "X"),
            keys=["up"],
            loc=_BORN,
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1)],
            tenant="ten",
        ),
        # Strict: {H, R} and {Hf, R} and {Hb, R} drop to the question; {H, F} stays.
        _first(
            project_remotes=_rem("P", "Q"),
            keys=["up"],
            loc=_BORN,
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1)],
            strict=True,
        ),
        _first(
            project_remotes=_rem("P"),
            keys=["up"],
            loc=_BORN,
            history={"fp": {"h": "fp1"}},
            project_witnesses=[_w("P", _A, 1, "fp1")],
            strict=True,
        ),
        _first(
            project_remotes=_rem("P"),
            keys=["up"],
            loc=_BORN,
            history={"fp": {"h": "fp1"}},
            project_witnesses=[_w("P", _A, 1, "fp1")],
        ),
        _first(
            project_remotes=_rem("P"),
            project_blobs=[
                {"project": "P", "witness": "w", "blob": b} for b in ("x1", "x2")
            ],
            keys=["up"],
            loc=_BORN,
            history={"objects": ["x1", "x2"]},
            strict=True,
        ),
        _first(
            project_files=[_file("P")],
            loc=dict(_BORN, files=_FILES),
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1)],
            strict=True,
        ),
        # Several strong, none held: asked.
        _first(
            project_remotes=_rem("P", "Q"),
            project_files=[_file("P")],
            keys=["up"],
            loc={"t": "tok1", "files": _FILES},
            checkouts=[_k("K5", "Q", token="tok1", machine="M2")],
        ),
        # Several strong whose tally order is not sorted: asked over them
        # sorted, the witnesses in the tally's order.
        _first(
            project_remotes=_rem("Q", "P"),
            project_files=[_file("P")],
            keys=["up"],
            loc={"t": "tok1", "files": _FILES},
            checkouts=[_k("K5", "Q", token="tok1", machine="M2")],
        ),
        _first(
            project_remotes=_rem("Q", "P"),
            declared_remotes=_rem("Q", "P"),
            keys=["up"],
            shallow=True,
        ),
        # A tie at the top strength that _specific leaves at two: every
        # strong candidate is asked, the lower one included.
        _first(
            project_remotes=_rem("P", "Q", "S"),
            project_files=[_file("P")],
            keys=["up"],
            loc=dict(_BORN, t="tok1", files=_FILES),
            history={"holds": [_A, _B, _C]},
            project_witnesses=[_w("P", _A, 1), _w("Q", _B, 2), _w("S", _C, 3)],
            checkouts=[_k("K5", "Q", token="tok1", machine="M2")],
        ),
        # One at the top strength among several strong: joined, no _specific.
        _first(
            project_remotes=_rem("P", "Q"),
            declared_remotes=_rem("Q"),
            project_files=[_file("P")],
            keys=["up"],
            shallow=True,
            loc=dict(_BORN, files=_FILES),
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1)],
        ),
        # A tie of which one is held: asked, no _specific.
        _first(
            project_remotes=_rem("P", "Q"),
            declared_remotes=_rem("Q"),
            keys=["up"],
            shallow=True,
            loc=_BORN,
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1)],
        ),
        # A tie of held projects: the traversal settles it, then does not.
        _first(history={"holds": [_A, _B], "reach": {_A: [_B]}}, **tie),
        _first(history={"holds": [_A, _B], "bounded": False}, **tie),
        _first(history={"holds": [_A, _B]}, **tie),
        _first(history={"holds": [_A, _B], "bounded": True}, strict=True, **tie),
        # No best at all: a reach cycle (a forged store), and git's empty
        # answer. Every strong candidate is asked.
        _first(history={"holds": [_A, _B], "reach": {_A: [_B], _B: [_A]}}, **tie),
        _first(
            history={"holds": [_A, _B], "git": True},
            ancestry=[[[_A, _B], []]],
            **tie,
        ),
        # One commit both hold: its own answer.
        _first(
            loc=_BORN,
            keys=["up"],
            project_remotes=_rem("P", "Q", "S"),
            project_witnesses=[_w("Q", _A, 1), _w("P", _A, 2), _w("S", _A, 3)],
            history={"holds": [_A]},
        ),
        # git's reading: wanted, answered, answered none, another set read.
        _first(history={"holds": [_A, _B], "git": True}, ancestry=[], **tie),
        _first(
            history={"holds": [_A, _B], "git": True},
            ancestry=[[[_A, _B], [_B]]],
            **tie,
        ),
        _first(
            history={"holds": [_A, _B], "git": True, "bounded": False},
            ancestry=[[[_A, _B], None]],
            **tie,
        ),
        _first(
            history={"holds": [_A, _B], "git": True, "reach": {_B: [_A]}},
            ancestry=[[[_A, _C], [_A]]],
            **tie,
        ),
        _first(history={"holds": [_A, _B]}, ancestry=[], **tie),
        # Contradictions: the project file names another history; tokens
        # of live checkouts with no commit in common.
        _first(
            project_files=[_file("S")],
            loc=dict(_BORN, files=_FILES),
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1)],
        ),
        _first(
            loc={"t": "tok1"},
            states={"/w/q": "live", "/w/s": "live"},
            checkouts=[_k("K5", "Q", token="tok1"), _k("K6", "S", token="tok1")],
            checkout_views=[_v("K5", "/w/q", 1), _v("K6", "/w/s", 2)],
        ),
        # Superseded tokens: alone, beside a remote, two, a root of None.
        _first(
            loc=dict(_BORN, t="tok1"),
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1), _w("Q", _C, 2)],
            **carrier,
        ),
        _first(
            loc=dict(_BORN, t="tok1"),
            keys=["up"],
            project_remotes=_rem("P", "Q"),
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1)],
            checkouts=[_k("K5", "Q", token="tok1"), _k("K6", "S", token="tok1")],
        ),
        _first(
            projects=_projects(_p("X", tenant="away")),
            loc=dict(_BORN, t="tok1", r=None, cwd="/w/c"),
            keys=["up"],
            project_remotes=_rem("X"),
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1)],
            checkouts=[_k("K5", "Q", token="tok1")],
        ),
        _first(
            loc=dict(_BORN, t="tok1"),
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1), _w("Q", _C, 2)],
            fail=["record", 1],
            **carrier,
        ),
        # Content: one, two, three, crowded, a project not known.
        _first(content=["P"]),
        _first(content=["Q", "P"]),
        _first(content=["S", "Q", "P"]),
        _first(content=["S", "Q", "P", "Q"]),
        _first(content=["Z"]),
        # The re-key: another object, none here, none recorded; the same
        # number with the birth unread and with another birth.
        *[
            _first(
                loc=dict(_BORN, o=here),
                history={"holds": [_A]},
                project_witnesses=[_w("P", _A, 1)],
                checkouts=[
                    _k(
                        "K1",
                        "P",
                        object_device=was[0],
                        object_inode=was[1],
                        object_birth=was[2],
                        common_device="9",
                        common_inode="9",
                    )
                ],
                checkout_views=[_v("K1", "/w/r", 1)],
                log=[
                    ["checkout_retired", '{"checkout": "K9", "into": "K2"}'],
                    ["checkout_put", '{"checkout": "K1"}'],
                ],
                strict=strict,
            )
            for here, was, strict in _REKEYS
        ],
        _first(
            loc=dict(_BORN, o=["16777220", "123", "b2"]),
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1)],
            checkouts=[_k("K1", "P", object_birth="b1")],
            checkout_views=[_v("K1", "/w/r", 1)],
            fail=["put", 1],
        ),
        _first(
            project_remotes=_rem("P", "Q"),
            keys=["up"],
            loc=_BORN,
            history={"holds": [_A]},
            project_witnesses=[_w("P", _A, 1)],
            fail=["next_id", 1],
        ),
    ]


def _join_cases() -> list[dict[str, Any]]:
    base = {
        "f": "join",
        "tables": {
            "projects": _projects(),
            "checkouts": [_k("K1", "P", object_device="1", object_inode="100")],
        },
        "loc": _BORN,
        "enclosing": ["E1"],
        "lines": ["before"],
    }
    return [
        dict(
            base,
            pid="P",
            cands=[["Q", ["R"]], ["P", ["C", "R", "H"]]],
            witnesses=[["Q", ["R"]], ["P", ["H", "R"]]],
        ),
        dict(
            base,
            pid="P",
            cands=[["P", ["B", "C", "H"]]],
            rekey=[["P", "K1"]],
            witnesses=[["P", ["B", "H"]]],
            tenant="ten",
            loc={"h": "h", "kind": "linked", "c": ["5", "6", None], "g": "/w/g"},
        ),
        dict(
            base,
            pid="P",
            cands=[["P", ["B", "H"]]],
            rekey=[["P", "K1"]],
            witnesses=[["P", ["B"]]],
            loc={"o": ["2", "200", None], "kind": None, "g": None},
        ),
        dict(
            base,
            pid="P",
            cands=[["P", ["B", "H"]]],
            rekey=[["P", "K1"]],
            witnesses=[],
            loc={"o": ["1", "100", "b9"], "kind": None},
        ),
        dict(
            base,
            pid="P",
            cands=[["P", ["H"]]],
            rekey=[["P", "K1"]],
            witnesses=[],
        ),
        dict(
            base, pid="P", cands=[["P", ["B", "H"]]], rekey=[["P", "K7"]], witnesses=[]
        ),
        dict(base, pid="Z", cands=[["P", ["H"]]], witnesses=[]),
    ]


# -- the drawn sightings ----------------------------------------------------------------


def _drawn(rng: _Lcg) -> dict[str, Any]:
    """One sighting drawn as the Rust test draws it."""
    pool = ["P1", "P2", "P3", "X1"]
    remotes = [{"project": p, "remote_key": "up"} for p in pool if rng.next(2)]
    witnesses = [
        _w(p, c * 40, i + 1)
        for i, (p, c) in enumerate(zip(pool[:3], "abc"))
        if rng.next(2)
    ]
    held = [None, "a", "b", "c"][rng.next(4)]
    born = rng.next(2) == 1
    files = []
    if rng.next(2):
        files.append({"file_id": "F1", "project": pool[rng.next(4)], "evidence": "e"})
    here_file = rng.next(2) == 1
    token = [None, "T1", ""][rng.next(3)]
    checkouts: list[Any] = []
    views: list[Any] = []
    states: dict[str, str] = {}
    if rng.next(2):
        checkouts.append(
            _k(
                "K7",
                pool[rng.next(4)],
                token="T1",
                machine=["M1", "M2"][rng.next(2)],
            )
        )
        views.append(_v("K7", "/w/t", 1))
        states["/w/t"] = ["live", "gone"][rng.next(2)]
    if rng.next(2):
        checkouts.append(
            _k(
                "K8",
                pool[rng.next(3)],
                object_device="1",
                object_inode=["100", "123"][rng.next(2)],
                object_birth=None,
            )
        )
        views.append(_v("K8", "/w/r", 2))
    loc: dict[str, Any] = {"t": token, "o": ["1", "123", None]}
    if born:
        loc["h"] = "h"
    if here_file:
        loc["files"] = _FILES
    content = [pool[rng.next(3)] for _ in range(rng.next(6))]
    strict = rng.next(2) == 1
    unread = rng.next(2) == 1
    history: Any = {"holds": [] if held is None else [held * 40]}
    if held is None and unread:
        history = None
    tables = {
        "projects": [_p(p, tenant="away" if p == "X1" else None) for p in pool],
        "project_remotes": remotes,
        "project_witnesses": witnesses,
        "project_files": files,
        "checkouts": checkouts,
        "checkout_views": views,
    }
    return {
        "f": "first",
        "tables": tables,
        "loc": loc,
        "keys": ["up"],
        "states": states,
        "history": history,
        "content": content,
        "strict": strict,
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


def _rows() -> list[Any]:
    """Every row past the header, made in this process."""
    rows = [_z(_run(c)) for c in [*_first_cases(), *_join_cases()]]
    return [*rows, _digest_row()]


def generate() -> dict[str, bytes]:
    child = (
        "from tests.contract.gen_membership_sight import _rows; "
        "import json; print(json.dumps(_rows()))"
    )
    output = subprocess.check_output(
        [sys.executable, "-c", child],
        cwd=Path(__file__).resolve().parents[2],
        env={**os.environ, "PYTHONHASHSEED": _HASH_SEED},
        text=True,
    )
    header = {"f": "header", "base": _bases(), "hash_seed": _HASH_SEED}
    return {"membership_sight.jsonl": jsonl([header, *json.loads(output)])}
