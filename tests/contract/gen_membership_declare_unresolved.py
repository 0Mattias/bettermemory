"""Fixtures: the writes made where nothing could be read (decision B6)
and the session-held resolution (decision B24) of `membership_declare`
(``membership_declare_unresolved.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership_declare/unresolved.rs``.
This pins `unresolved_home`, `_register_unresolved`, `_unresolved_at`,
`_unresolved_of`, `session_resolution`, `_settle_unresolved` (with
`_unresolved_line`), `_answer_unresolved` and `_answer_import` over the
real `Membership` on `_Unresolved`: the recording store `_Moves` of
`gen_membership_declare_moves` given the ``proposal`` kind, keyed by id,
as `gen_membership_legacy`'s stub puts it. The clock is fixed and the
model's session is ``S1``.

Each case holds ``f`` (the function), ``tables`` (the name of one of
the header's table sets, ``sets``), ``with`` (rows added to the set's
tables, by table), ``loc`` (the location's fields that differ from
``machine`` M1, ``cwd`` /w/r, ``state`` indeterminate), ``a`` (the other
arguments), the resolution given (``res``, its fields past the
defaults), the proposal and checkout an answer is given (``pr`` and
``k``, read before the calls are recorded) and the declaration's
``decl`` fields, ``fail`` (a store call made to fail, ``[method, n]``,
counted from the first recorded call); and what it gave: ``o`` the answer (a record home as
``[project, checkout, rule]``, a checkout as ``[row, views]``, a
resolution as its fields, ``rows`` as numbers) or ``{"raised": [class,
text]}`` (the text kept for KeyError and the store's error), ``calls`` the store calls in
order and ``rows`` the model's collected row numbers. Rows are spelled
against the header's ``k`` (``$k``) and ``p`` (``$p``) as in
``membership_declare_moves.jsonl``.

Not gated: every id and path is ASCII and is compared as spelled.
"""

from __future__ import annotations

import dataclasses
from typing import Any

from bettermemory import membership as mm
from bettermemory import membership_declare as md
from bettermemory.membership_records import Checkout, Declaration, Location, Resolution

from ._common import jsonl
from .gen_membership_core import _checkout, _k, _now, _raised, _spelled
from .gen_membership_declare_moves import _Moves, _p, _z
from .gen_membership_rows import _CHECKOUT, _PROJECT, _PROPOSAL, enc

_NOM = "<no machine>"


class _Unresolved(_Moves):
    """`_Moves` with the ``proposal`` kind, keyed by id."""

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


def _u(
    kid: str,
    project: str,
    machine: str,
    sessions: list[str],
    *,
    replaced: str | None = None,
    registered: str = "2026-01-01T00:00:00",
) -> dict[str, Any]:
    """An ``unresolved`` checkout row."""
    return _k(
        kid,
        project,
        machine=machine,
        kind="unresolved",
        git_dir=None,
        token=None,
        token_status="n/a",
        registered=registered,
        unresolved_json={"sessions": sessions, "replaced_by": replaced},
    )


def _v(kid: str, machine: str, path: str, order: int) -> dict[str, Any]:
    return {
        "checkout": kid,
        "machine": machine,
        "path": path,
        "first_seen": "t1",
        "last_seen": "t2",
        "seen_order": order,
    }


def _h(rid: str, project: str, kind: str = "memory") -> dict[str, Any]:
    return {"record_id": rid, "project": project, "kind": kind, "rule": "r"}


def _q(qid: str, checkout: str, kind: str, evidence: Any, **kw: Any) -> dict[str, Any]:
    return {
        **_PROPOSAL,
        "id": qid,
        "checkout": checkout,
        "kind": kind,
        "candidates_json": ["P1"],
        "evidence_json": evidence,
        "reason": "unresolved_location" if kind == "legacy" else "imported",
        "signature_json": None,
        **kw,
    }


_PROJECTS = [
    _p("P1", name="app"),
    _p("P2", name="lib", parent="P1"),
    _p("P5", name="org", boundary=1, tenant="P5"),
    _p("P4", name="svc", parent="P5", tenant="P5"),
    _p("P6", name="r", provisional="indeterminate"),
    _p("P7", name="r", provisional="deferred"),
    _p("P8", name="old", merged_into="P1"),
    _p("P9", name="r", provisional="indeterminate"),
    _p("P10", name="imported", provisional="import"),
    _p("P12", name="e", provisional="indeterminate"),
    _p("P13", name="e", provisional="indeterminate"),
    _p("7", name="seven", provisional="import"),
]

_CHECKOUTS = [
    _k("K1", "P1"),
    _k("K2", "P4"),
    _u("K3", "P6", "M1", ["S2"]),
    _u("K4", "P7", _NOM, []),
    _u("K5", "P9", "M2", ["S9"]),
    _u("K6", "P6", "M1", ["S2"], replaced="K1"),
    _u("K7", "P12", "M1", [], registered="2026-02-02T00:00:00"),
    _u("K8", "P13", "M1", ["S2"], registered="2026-02-02T00:00:00"),
    _u("K9", "P12", "M1", [], registered="2026-01-01T00:00:00"),
    _u("K11", "P8", "M1", ["S3"]),
    _k("K12", "P99"),
    _u("K13", "P9", "M1", ["S2", "S9"]),
]

_VIEWS = [
    _v("K1", "M1", "/w/r", 1),
    _v("K1", "M2", "/w/other", 2),
    _v("K2", "M1", "/w/q", 3),
    _v("K3", "M1", "/w/r", 4),
    _v("K4", _NOM, "/w/r", 5),
    _v("K5", "M2", "/w/r", 6),
    _v("K6", "M1", "/w/r", 7),
    _v("K7", "M1", "/w/e", 8),
    _v("K8", "M1", "/w/e", 9),
    _v("K9", "M1", "/w/e", 10),
    _v("K11", "M1", "/w/m", 11),
    _v("K12", "M1", "/w/t", 12),
    _v("K3", "M1", "/w/t", 13),
    _v("K13", "M1", "/w/s", 14),
    _v("K13", "M1", "/w/s2", 15),
]

_HOMES = [
    _h("R1", "P6"),
    _h("R2", "P6"),
    _h("R3", "P6", "episode"),
    _h("R4", "P9"),
    _h("R5", "P12", "episode"),
]

_QUESTIONS = [
    _q("Q1", "K1", "legacy", {"unresolved_project": "P9"}),
    _q("Q2", "K1", "import", {"imported_project": "P10", "source": "s"}),
    _q("Q3", "K2", "import", {"imported_project": "P10"}),
    _q("Q4", "K1", "import", {"imported_project": "7"}),
    _q("Q5", "K1", "import", {"imported_project": "P10"}, state="answered"),
    _q("Q6", "K1", "legacy", {"unresolved_project": "P6", "unresolved_checkout": "K3"}),
    _q("Q7", "K1", "legacy", {"unresolved_project": "P6", "unresolved_checkout": "K6"}),
    _q("Q8", "K1", "legacy", {"unresolved_project": "P6"}),
    _q("Q9", "K1", "import", {"source": "s"}),
    _q("Q10", "K2", "import", {"imported_project": "7"}),
    _q("Q11", "K1", "import", {"imported_project": None}),
    _q("Q12", "K1", "import", {"imported_project": 7}),
    _q("Q13", "K1", "import", {"imported_project": "P2"}),
    _q(
        "Q14",
        "K1",
        "legacy",
        {"unresolved_project": "P6", "unresolved_checkout": "K3"},
        state="answered",
    ),
    _q("Q15", "K12", "legacy", {"unresolved_project": "P6"}),
]

_WORLD: dict[str, list[dict[str, Any]]] = {
    "projects": _PROJECTS,
    "checkouts": _CHECKOUTS,
    "checkout_views": _VIEWS,
    "homes": _HOMES,
}

_SETS: dict[str, dict[str, Any]] = {
    "world": _WORLD,
    "asks": {**_WORLD, "proposals": _QUESTIONS},
    # A boundary that is asked about, and the ids in its files.
    "walls": {
        "projects": [
            _p("P1", name="app"),
            _p("P2", name="lib"),
            _p("P3", name="app", boundary=1, tenant="P3", provisional="import"),
        ],
        "checkouts": [_k("K1", "P1"), _k("K2", "P2")],
        "checkout_views": [_v("K1", "M1", "/w/r", 1), _v("K2", "M1", "/w/r/in", 2)],
        "project_files": [{"file_id": "F2", "project": "P2", "evidence": "e"}],
        "proposals": [
            _q(
                "Q1",
                "K1",
                "import",
                {"imported_project": "P3", "file_ids": ["F1", "F2"]},
            )
        ],
    },
    "empty": {},
}


def _tables(case: dict[str, Any]) -> dict[str, Any]:
    tables = {t: list(rs) for t, rs in _SETS[case["tables"]].items()}
    for t, rs in case.get("with", {}).items():
        tables[t] = [*tables.get(t, []), *rs]
    return tables


def _loc(spec: dict[str, Any]) -> Location:
    return Location(
        machine=spec.get("machine", "M1"),
        cwd=spec.get("cwd", "/w/r"),
        state=spec.get("state", "indeterminate"),
        root=spec.get("root"),
        evicted=spec.get("evicted", False),
        detail=spec.get("detail", ""),
        session=spec.get("session"),
    )


def _res(spec: dict[str, Any]) -> Resolution:
    fields: dict[str, Any] = {
        "outcome": "silent",
        "project": "P1",
        "checkout": "K1",
        "rule": "r",
    }
    fields.update(spec)
    for key in ("candidates", "chain", "lines", "rows"):
        if key in fields:
            fields[key] = tuple(fields[key])
    return Resolution(**fields)


def _out(v: Any) -> Any:
    if isinstance(v, Resolution):
        d = dataclasses.asdict(v)
        return {k: list(x) if isinstance(x, tuple) else x for k, x in d.items()}
    if isinstance(v, Checkout):
        return _checkout(v)
    if isinstance(v, list):
        return [_out(x) for x in v]
    if isinstance(v, tuple):
        return list(v)
    return v


def _call(m: mm.Membership, case: dict[str, Any], pr: Any, k: Any) -> Any:
    f = case["f"]
    a = case.get("a", [])
    loc = _loc(case.get("loc", {}))
    if f == "home":
        return md.unresolved_home(m, loc, session=a[0])
    if f == "register":
        return md._register_unresolved(m, loc, a[0], a[1], a[2])
    if f == "at":
        return md._unresolved_at(m, a[0], a[1])
    if f == "of":
        return md._unresolved_of(m, a[0], a[1])
    if f == "session":
        return md.session_resolution(m, loc, _res(case["res"]), a[0])
    if f == "settle":
        return md._settle_unresolved(m, loc, _res(case["res"]))
    decl = Declaration("answer", "user", **case.get("decl", {}))
    if f == "answer_unresolved":
        return md._answer_unresolved(m, pr, k, decl, a[0], join=a[1])
    if f == "answer_import":
        return md._answer_import(m, pr, k, decl, a[0], join=a[1])
    raise AssertionError(f)


def _model(case: dict[str, Any]) -> tuple[_Unresolved, mm.Membership]:
    stub = _Unresolved(_tables(case), [], None)
    m = mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        now=lambda: _now(["2026-03-04T05:06:07", 0]),
        session="S1",
        liveness=lambda k, v: "live",
    )
    return stub, m


def _run(case: dict[str, Any]) -> dict[str, Any]:
    stub, m = _model(case)
    pr = m.proposal(case["pr"]) if "pr" in case else None
    k = m.checkout(case["k"]) if "k" in case else None
    stub.log.clear()
    stub.calls.clear()
    stub.fail = case.get("fail")
    out = dict(case)
    if "with" in case:
        out["with"] = {t: enc(rs) for t, rs in sorted(case["with"].items())}
    try:
        out["o"] = enc(_out(_call(m, case, pr, k)))
    except Exception as e:  # noqa: BLE001
        out["o"] = _raised(e)
    out["calls"] = enc(stub.log)
    out["rows"] = list(m._rows)
    return _z(out)


def _c(f: str, tables: str = "world", **kw: Any) -> dict[str, Any]:
    return {"f": f, "tables": tables, **kw}


def _home_cases() -> list[dict[str, Any]]:
    return [
        _c("home", loc={"state": "repo"}, a=[None]),
        _c("home", loc={"state": "repo", "cwd": "/w/n", "evicted": True}, a=["S5"]),
        _c("home", loc={"state": "outside", "cwd": "/w/n", "evicted": True}, a=[None]),
        _c("home", loc={"cwd": "/w/n/", "detail": "unreadable"}, a=["S5"]),
        _c("home", loc={"cwd": "/w/n", "session": "S6"}, a=[None]),
        _c("home", loc={"cwd": "/w/n", "session": "S6"}, a=["S5"]),
        _c("home", loc={"cwd": "/w/n"}, a=[None]),
        _c("home", loc={"cwd": "/", "evicted": True}, a=[None]),
        _c("home", loc={"cwd": "/w/deep/name/"}, a=[None]),
        _c("home", loc={"cwd": "/w/r"}, a=["S7"]),
        _c("home", loc={"cwd": "/w/r/"}, a=["S2"]),
        _c("home", loc={"cwd": "/w/r"}, a=[None]),
        _c("home", loc={"cwd": "/w/r", "session": "S2"}, a=[None]),
        _c("home", loc={"cwd": "/w/r", "machine": _NOM}, a=["S8"]),
        _c(
            "home",
            loc={"cwd": "/w/r", "machine": "M2", "evicted": True, "state": "repo"},
            a=["S9"],
        ),
        _c("home", loc={"cwd": "/w/e"}, a=["S4"]),
        _c("home", "empty", loc={"cwd": "/w/n"}, a=["S5"]),
        _c("register", loc={"cwd": "/w/n/", "detail": "d"}, a=["P6", "deferred", None]),
        _c("register", loc={"cwd": "/w/n"}, a=["P6", "indeterminate", "S2"]),
        _c("at", a=["M1", "/w/e"]),
        _c("at", a=["M1", "/w/r/"]),
        _c("at", a=[_NOM, "/w/r"]),
        _c("at", a=["M1", "/w/n"]),
        _c("at", a=["M1", "/w/q"]),
        _c("of", a=["S2", "/w/r"]),
        _c("of", a=["S9", "/w/r"]),
        _c("of", a=["S2", "/w/e"]),
        _c("of", a=["S0", "/w/r"]),
        _c("of", a=["S2", "/w/s/"]),
    ]


def _session_cases() -> list[dict[str, Any]]:
    s = {"session": "S1"}
    return [
        _c("session", loc={"state": "repo", **s}, res={}, a=["/w/r"]),
        _c("session", loc={}, res={}, a=["/w/r"]),
        _c("session", loc=s, res={"checkout": None}, a=["/w/r"]),
        _c("session", loc=s, res={"project": None}, a=["/w/r"]),
        _c("session", loc=s, res={"project": "global"}, a=["/w/r"]),
        _c("session", loc=s, res={"checkout": "K404"}, a=["/w/r"]),
        _c("session", loc=s, res={"checkout": "K3", "project": "P6"}, a=["/w/r"]),
        _c("session", loc={"cwd": "/w/x", **s}, res={}, a=["/w/r"]),
        _c("session", loc={"cwd": "/w/other", **s}, res={}, a=["/w/other"]),
        _c(
            "session",
            loc={"cwd": "/w/r/sub", **s},
            res={"project": "P2", "chain": ["P2", "P8", "P1"], "tenant": "T0"},
            a=["/w/r/sub"],
        ),
        _c(
            "session",
            loc={"cwd": "/w/r/sub/deeper", **s},
            res={"project": "P8", "chain": ["P8", "P1"]},
            a=["/w/r/sub"],
        ),
        _c(
            "session",
            loc={"cwd": "/w/r/other", **s},
            res={"project": "P2", "chain": ["P2", "P1", "P5", "P4"], "tenant": "T0"},
            a=["/w/r/sub"],
        ),
        _c(
            "session",
            loc={"cwd": "/w/r", **s},
            res={"project": "P2", "chain": ["P2"]},
            a=["/w/r/sub"],
        ),
        _c(
            "session",
            loc={"cwd": "/w/q/a", **s},
            res={"checkout": "K2", "project": "P4", "chain": ["P4", "P5"]},
            a=["/w/q"],
        ),
        _c(
            "session",
            loc={"cwd": "/w/q", **s},
            res={"checkout": "K2", "project": "P4", "chain": []},
            a=["/w/elsewhere"],
        ),
        _c(
            "session",
            loc={"cwd": "/w/r/sub", **s},
            res={"project": "P2", "chain": ["P2", "P99", "P5"], "tenant": "T0"},
            a=["/w/r"],
        ),
        _c(
            "session",
            loc={"cwd": "/w/t", **s},
            res={"checkout": "K12", "project": "P99", "chain": ["P99"]},
            a=["/w/elsewhere"],
        ),
        _c(
            "session",
            loc={"cwd": "/w/r", **s},
            res={"project": "P1", "chain": ["P1", "P5"]},
            a=["/w/r"],
        ),
        # K1 (machine M1) is viewed at /w/other only on M2: the views read
        # are those on the checkout's own machine, not the location's.
        _c(
            "session",
            loc={"cwd": "/w/other", "machine": "M2", **s},
            res={},
            a=["/w/other"],
        ),
        # The tenant is the first boundary: P99 after it is never read.
        _c(
            "session",
            loc={"cwd": "/w/r", **s},
            res={"project": "P1", "chain": ["P1", "P5", "P99"]},
            a=["/w/r"],
        ),
        # The hooked chain is skipped by the prior project's chain (P2,
        # P1), not by the checkout's (P1).
        _c(
            "session",
            loc={"cwd": "/w/r/other", **s},
            res={"project": "P2", "chain": ["P2", "P4", "P5"]},
            a=["/w/r/sub"],
        ),
        # A store error reading the checkout is not the KeyError caught.
        _c("session", loc=s, res={}, a=["/w/r"], fail=["rows", 1]),
    ]


def _settle_cases() -> list[dict[str, Any]]:
    out = [
        _c("settle", loc={"cwd": "/w/r"}, res={"checkout": None}),
        _c("settle", loc={"cwd": "/w/n"}, res={}),
        _c("settle", loc={"cwd": "/w/n", "root": ""}, res={}),
        _c("settle", loc={"cwd": "/w/n", "root": "/w/n/"}, res={}),
        _c("settle", loc={"cwd": "/w/n/a", "root": "/w/n"}, res={}),
        _c("settle", loc={"cwd": "/w/n", "machine": _NOM}, res={}),
        _c("settle", loc={"cwd": "/w/r", "session": "S9"}, res={}),
        _c("settle", loc={"cwd": "/w/r/sub", "root": "/w/r", "session": "S2"}, res={}),
        _c("settle", loc={"cwd": "/w/r"}, res={"lines": ["before"]}),
        _c("settle", loc={"cwd": "/w/r"}, res={"outcome": "new", "proposal": "Q77"}),
        _c("settle", loc={"cwd": "/w/r"}, res={"outcome": "ask", "proposal": ""}),
        _c("settle", "asks", loc={"cwd": "/w/r"}, res={}),
        _c("settle", "asks", loc={"cwd": "/w/r", "machine": "M2"}, res={}),
        _c("settle", loc={"cwd": "/w/r", "machine": _NOM}, res={}),
        _c("settle", loc={"cwd": "/w/m"}, res={}),
        _c("settle", loc={"cwd": "/w/m", "session": "S3"}, res={}),
        _c("settle", loc={"cwd": "/w/e", "root": "/w/m"}, res={}),
        _c("settle", loc={"cwd": "/w/e", "session": "S2"}, res={"checkout": "K2"}),
        _c("settle", loc={"cwd": "/w/s", "root": "/w/s2", "session": "S0"}, res={}),
        _c("settle", loc={"cwd": "/w/s", "root": "/w/s2", "session": "S9"}, res={}),
        _c("settle", loc={"cwd": "/w/r"}, res={"checkout": "K404"}),
        _c("settle", loc={"cwd": "/w/n"}, res={"checkout": "K404"}),
        _c("settle", loc={"cwd": "/w/t"}, res={"checkout": "K12"}),
        _c("settle", "asks", loc={"cwd": "/w/t"}, res={"checkout": "K12"}),
        _c(
            "settle",
            loc={"cwd": "/w/r"},
            res={"checkout": "K12"},
            with_={"projects": [_p("P99", name="gone")]},
        ),
        _c(
            "settle",
            loc={"cwd": "/w/r"},
            res={},
            with_={"checkout_views": [_v("K7", "M1", "/w/r", 20)]},
        ),
        # An open question of another kind naming the same project is not
        # the legacy question looked for: the id is minted, then KeyError.
        _c(
            "settle",
            loc={"cwd": "/w/t"},
            res={"checkout": "K12"},
            with_={
                "proposals": [_q("QZ", "K12", "import", {"unresolved_project": "P6"})]
            },
        ),
        # A store error reading the resolved checkout passes through.
        _c("settle", loc={"cwd": "/w/r"}, res={}, fail=["rows", 11]),
    ]
    # A shown line already among the resolution's lines: the line of the
    # first run, given back.
    base = _c("settle", loc={"cwd": "/w/r"}, res={})
    shown = _call(_model(base)[1], base, None, None).lines[-1]
    out.append(_c("settle", loc={"cwd": "/w/r"}, res={"lines": [shown]}))
    return out


def _answer_cases() -> list[dict[str, Any]]:
    by = "declaration:u"
    t = "asks"
    au = "answer_unresolved"
    ai = "answer_import"
    return [
        _c(au, t, pr="Q6", k="K1", a=[by, True]),
        _c(au, t, pr="Q6", k="K1", a=[by, True], decl={"target": "P2", "said": "yes"}),
        _c(au, t, pr="Q6", k="K1", a=[by, True], decl={"target": ""}),
        _c(au, t, pr="Q6", k="K2", a=[by, True], decl={"target": "P8"}),
        _c(au, t, pr="Q6", k="K1", a=[by, False]),
        _c(au, t, pr="Q6", k="K1", a=[by, False], decl={"name": "named"}),
        _c(au, t, pr="Q6", k="K1", a=[by, False], decl={"name": ""}),
        _c(au, t, pr="Q7", k="K1", a=[by, True]),
        _c(au, t, pr="Q8", k="K1", a=[by, True]),
        _c(au, t, pr="Q1", k="K1", a=[by, False]),
        _c(au, t, pr="Q14", k="K1", a=[by, True]),
        _c(au, t, pr="Q6", k="K1", a=[by, True], decl={"target": "P99"}),
        _c(ai, t, pr="Q2", k="K1", a=[by, True]),
        _c(ai, t, pr="Q2", k="K1", a=[by, True], decl={"target": "P10"}),
        _c(ai, t, pr="Q2", k="K1", a=[by, True], decl={"target": "P2"}),
        _c(ai, t, pr="Q2", k="K1", a=[by, True], decl={"target": ""}),
        _c(ai, t, pr="Q2", k="K1", a=[by, False]),
        *(_c(ai, "walls", pr="Q1", k="K1", a=[by, join]) for join in (True, False)),
        _c(ai, t, pr="Q13", k="K1", a=[by, False]),
        _c(ai, t, pr="Q9", k="K1", a=[by, True]),
        _c(ai, t, pr="Q9", k="K1", a=[by, False]),
        _c(ai, t, pr="Q11", k="K1", a=[by, False]),
        _c(ai, t, pr="Q4", k="K1", a=[by, True]),
        _c(ai, t, pr="Q12", k="K1", a=[by, False]),
        _c(ai, t, pr="Q4", k="K1", a=[by, False]),
        _c(ai, t, pr="Q5", k="K1", a=[by, True]),
        _c(ai, t, pr="Q3", k="K2", a=[by, True], decl={"target": "P1"}),
    ]


def _cases() -> list[dict[str, Any]]:
    out = [*_home_cases(), *_session_cases(), *_settle_cases(), *_answer_cases()]
    for case in out:
        if "with_" in case:
            extra = case.pop("with_")
            if extra:
                case["with"] = extra
    return out


def generate() -> dict[str, bytes]:
    header = {
        "f": "header",
        "k": enc(_CHECKOUT),
        "p": enc(_PROJECT),
        "sets": {name: _z(_spelled(t)) for name, t in sorted(_SETS.items())},
    }
    rows = [_run(c) for c in _cases()]
    return {"membership_declare_unresolved.jsonl": jsonl([header, *rows])}
