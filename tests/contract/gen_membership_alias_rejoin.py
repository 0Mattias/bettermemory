"""Fixtures: the alias rule's rejoin (``membership_alias_rejoin.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership_alias/rejoin.rs``. This
pins `rejoin`, `planned` and `_keys` of `membership_alias`, and through
them `_held`, `_target`, `_alias_clones` and the memos `_PASSED` and
`_HOLDS`, over the real `Membership` on the recording store of
`gen_membership_alias_rules` (`_AliasStub`), with a liveness that answers
``gone`` for a path under ``/gone`` and ``live`` for any other, and a
history reader that notes each ``holds`` call in the store's calls and
answers the commits of the case's ``holds`` it was asked.

The header holds ``bases``: per table, the row a case's partial row is
laid over (spelled by `enc`). A case holds ``tables`` (partial rows by
table, spelled by `enc`), ``log`` (``[kind, payload text]`` rows,
numbered from 1, store id ``S1``) and ``holds``. Each case calls
`membership_alias._clear` first, then runs its steps over one model. A
step is ``s``, one of:

- ``["rejoin", checkout id, loc, tenant]``: the checkout built from its
  table row with no views; answering its lines;
- ``["planned", projects, loc, checkout id or null]``: answering
  ``[sorted projects, checkout ids]``;
- ``["keys", loc]``: `_keys`, answering ``[sorted aliases, sorted fetched]``;
- ``["reopen"]`` (a new store object with the same store id, rows and
  log, and a new model over it), ``["clear"]`` (`_clear`);

where ``loc`` is ``{"head", "tips", "remotes", "aliases", "history",
"root"}`` (the location of machine ``M1`` at cwd ``/w/c``; ``history``
whether it has a reader). A call step records ``r`` (the answer, or
``{"raised": [class, text]}``), ``calls`` (the store calls and events in
order, `enc`), and ``passed`` and ``holds``, the keys `_PASSED` and
`_HOLDS` keep after it, oldest first, each tuple as a list. Not gated:
every id, key and path is ASCII and no answer follows the Python release
or the system.
"""

from __future__ import annotations

import copy
from typing import Any

from bettermemory import membership as mm
from bettermemory import membership_alias as ma
from bettermemory.membership_rows import _checkout_from

from ._common import jsonl
from .gen_membership_core import _now, _raised
from .gen_membership_rows import _CHECKOUT, _PROJECT, _PROPOSAL, _VIEW, enc
from .gen_membership_alias_rules import _AliasStub, _mint, _put, _r

_GH = "gh:a/b"
_FULL = "https://h/a/b"
_HEX = "0123456789abcdef" * 2 + "01234567"

_BASES: dict[str, dict[str, Any]] = {
    "projects": _PROJECT,
    "checkouts": _CHECKOUT,
    "checkout_views": _VIEW,
    "proposals": _PROPOSAL,
}


class _History:
    """A history reader that notes each ``holds`` call in the store's
    calls and answers the commits asked that it holds."""

    def __init__(self, stub: _AliasStub, held: list[str]) -> None:
        self.stub = stub
        self.held = set(held)

    def holds(self, commits: Any) -> set[str]:
        self.stub.log.append(["holds", list(commits)])
        return {c for c in commits if c in self.held}


def _liveness(checkout: Any, view: Any) -> str:
    return "gone" if view.path.startswith("/gone") else "live"


def _model(stub: _AliasStub) -> Any:
    return mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        liveness=_liveness,
        now=lambda: _now(["2026-03-04T05:06:07", 0]),
    )


def _full(tables: dict[str, list[dict[str, Any]]]) -> dict[str, list[dict[str, Any]]]:
    return {
        t: [dict(_BASES[t]) | r if t in _BASES else dict(r) for r in rows]
        for t, rows in tables.items()
    }


def _location(spec: dict[str, Any], history: Any) -> Any:
    return mm.Location(
        machine="M1",
        cwd="/w/c",
        state="repo",
        root=spec["root"],
        kind="primary",
        head=spec["head"],
        ref_tips=tuple(spec["tips"]),
        remote_keys=frozenset(spec["remotes"]),
        alias_keys=frozenset(spec["aliases"]),
        history=history if spec["history"] else None,
    )


def _keys_of(memo: Any) -> list[Any]:
    return [[list(x) if isinstance(x, tuple) else x for x in key] for key in memo]


def _call(m: Any, s: list[Any], full: dict[str, Any], held: list[str]) -> Any:
    history = _History(m._store, held)
    if s[0] == "keys":
        aliases, fetched = ma._keys(_location(s[1], history))
        return [sorted(aliases), sorted(fetched)]
    loc = _location(s[2], history)
    if s[0] == "rejoin":
        row = next(r for r in full["checkouts"] if r["id"] == s[1])
        return ma.rejoin(m, _checkout_from(row, ()), loc, s[3])
    if s[0] == "planned":
        k = None
        if s[3] is not None:
            row = next(r for r in full["checkouts"] if r["id"] == s[3])
            k = _checkout_from(row, ())
        qs, cs = ma.planned(m, s[1], loc, k)
        return [sorted(qs), [c.id for c in cs]]
    raise AssertionError(s[0])


def _run(case: dict[str, Any]) -> dict[str, Any]:
    ma._clear()
    full = _full(case["tables"])
    log = [list(r) for r in case.get("log", [])]
    box: dict[str, Any] = {"committed": None}
    m = _model(_AliasStub(copy.deepcopy(full), log, box))
    held = case.get("holds", [])
    steps = []
    for s in case["steps"]:
        m._store.log = []
        out: dict[str, Any] = {"s": s}
        if s[0] == "reopen":
            m = _model(_AliasStub(m._store.tables, log, box))
        elif s[0] == "clear":
            ma._clear()
        else:
            try:
                out["r"] = _call(m, s, full, held)
            except Exception as e:  # noqa: BLE001
                out["r"] = _raised(e)
            out["calls"] = enc(m._store.log)
            out["passed"] = _keys_of(ma._PASSED)
            out["holds"] = _keys_of(ma._HOLDS)
        steps.append(out)
    return {
        "case": case["case"],
        "tables": {t: enc(rows) for t, rows in sorted(case["tables"].items())},
        "log": case.get("log", []),
        "holds": held,
        "steps": steps,
    }


def _loc(**kw: Any) -> dict[str, Any]:
    spec: dict[str, Any] = {
        "head": "h1",
        "tips": [],
        "remotes": [_GH, _FULL],
        "aliases": [_GH],
        "history": True,
        "root": "/w/alias",
    }
    return spec | kw


_LOC = _loc()


def _world(**over: list[dict[str, Any]]) -> dict[str, list[dict[str, Any]]]:
    """P1, minted on the alias, and P2, fetching from the URL it stands
    for: K1 the alias clone and K2 the full-URL clone, both seen here."""
    tables: dict[str, list[dict[str, Any]]] = {
        "projects": [{"id": "P1", "name": "alias"}, {"id": "P2", "name": "lib"}],
        "checkouts": [
            {"id": "K1", "project": "P1", "remotes_json": [_GH]},
            {"id": "K2", "project": "P2", "remotes_json": [_FULL]},
        ],
        "checkout_views": [
            {"checkout": "K1", "path": "/w/alias", "seen_order": 1},
            {"checkout": "K2", "path": "/w/full", "seen_order": 1},
        ],
        "project_remotes": [
            {"project": "P1", "remote_key": _GH},
            {"project": "P1", "remote_key": _FULL},
            {"project": "P2", "remote_key": _FULL},
        ],
        "project_witnesses": [
            {"project": "P2", "commit_id": _HEX.upper(), "arrival": 1},
        ],
        "proposals": [],
    }
    return tables | over


_LOG = [_mint("P1"), _put("K1", "P1", (_GH,))]


def _case(name: str, steps: list[Any], **kw: Any) -> dict[str, Any]:
    tables = kw.pop("tables", _world())
    return {
        "case": name,
        "tables": tables,
        "log": kw.get("log", _LOG),
        "holds": kw.get("holds", [_HEX]),
        "steps": steps,
    }


def _rejoin(loc: dict[str, Any] = _LOC, tenant: str | None = None) -> list[Any]:
    return ["rejoin", "K1", loc, tenant]


def _keys_cases() -> list[dict[str, Any]]:
    locs = [
        _LOC,
        _loc(aliases=[]),
        _loc(aliases=["gh:x/y"]),
        _loc(remotes=[_GH], aliases=[_GH]),
        _loc(head=None),
        _loc(head=None, tips=["t1"]),
        _loc(history=False),
        _loc(remotes=[_GH, "gh:c/d", _FULL, "https://h/c/d"], aliases=[_GH, "gh:c/d"]),
    ]
    steps: list[Any] = [["keys", x] for x in locs]
    steps += [_rejoin(x) for x in locs[1:5]]
    steps.append(_rejoin(locs[6]))
    steps += [["planned", ["P1"], x, None] for x in locs[1:5]]
    return [_case("keys and no alias read", steps)]


def _merge_cases() -> list[dict[str, Any]]:
    tenant = _world(
        projects=[
            {"id": "P1", "name": "alias", "tenant": "T"},
            {"id": "P2", "name": "lib", "tenant": "T"},
        ]
    )
    return [
        _case("the merge and its line", [_rejoin(), _rejoin()]),
        _case(
            "the merge under a tenant, from the cwd",
            [_rejoin(_loc(root=None), "T")],
            tables=tenant,
        ),
        _case(
            "the merge with two aliases and two fetched keys",
            [
                _rejoin(
                    _loc(
                        remotes=[_GH, "gh:c/d", _FULL, "https://h/c/d"],
                        aliases=[_GH, "gh:c/d"],
                        root="",
                    )
                )
            ],
            tables=_world(
                checkouts=[
                    {"id": "K1", "project": "P1", "remotes_json": [_GH, "gh:c/d"]},
                    {
                        "id": "K2",
                        "project": "P2",
                        "remotes_json": ["https://h/c/d", _FULL],
                    },
                ],
                project_remotes=[
                    {"project": "P2", "remote_key": _FULL},
                    {"project": "P2", "remote_key": "https://h/c/d"},
                ],
            ),
            log=[_mint("P1"), _put("K1", "P1", (_GH, "gh:c/d"))],
        ),
        _case(
            "a merged alias project is read as its canonical project",
            [_rejoin()],
            tables=_world(
                projects=[
                    {"id": "P1", "name": "alias", "merged_into": "P3"},
                    {"id": "P2", "name": "lib"},
                    {"id": "P3", "name": "alias3"},
                ],
            ),
            log=[_mint("P3"), _put("K0", "P3", (_GH,))],
        ),
    ]


def _passed_cases() -> list[dict[str, Any]]:
    unsettled = _world(
        projects=[
            {"id": "P1", "name": "alias", "provisional": "Q9"},
            {"id": "P2", "name": "lib"},
        ]
    )
    return [
        _case(
            "a repeated sighting answered from the memo, across a store",
            [
                _rejoin(),
                _rejoin(),
                ["reopen"],
                _rejoin(),
                _rejoin(_loc(head="h2")),
                _rejoin(tenant="T"),
                ["clear"],
                _rejoin(),
            ],
            tables=unsettled,
        ),
    ]


def _refusal_cases() -> list[dict[str, Any]]:
    w = _world()
    p3 = [*w["projects"], {"id": "P3", "name": "other"}]
    p3_remote = [*w["project_remotes"], {"project": "P3", "remote_key": _FULL}]
    twin = _loc(remotes=[_GH, "gh:c/d", _FULL], aliases=[_GH, "gh:c/d"])
    k3_cd = [*w["checkouts"], {"id": "K3", "project": "P1", "remotes_json": ["gh:c/d"]}]
    return [
        _case(
            "refused: an unsettled alias project",
            [_rejoin(), _rejoin(tenant="T")],
            tables=_world(
                projects=[
                    {"id": "P1", "name": "alias", "parent": "P2"},
                    {"id": "P2", "name": "lib"},
                ]
            ),
        ),
        _case(
            "refused: no holder",
            [_rejoin()],
            tables=_world(project_remotes=w["project_remotes"][:2]),
        ),
        _case(
            "refused: two holders",
            [_rejoin()],
            tables=_world(projects=p3, project_remotes=p3_remote),
        ),
        _case(
            "a provisional holder is not counted",
            [_rejoin()],
            tables=_world(
                projects=[
                    *w["projects"],
                    {"id": "P3", "name": "x", "provisional": "Q9"},
                ],
                project_remotes=p3_remote,
            ),
        ),
        _case(
            "refused: a holder of some fetched keys only",
            [_rejoin(_loc(remotes=[_GH, _FULL, "https://h/x/y"]))],
        ),
        _case(
            "refused: an unsettled holder",
            [_rejoin()],
            tables=_world(
                projects=[
                    {"id": "P1", "name": "alias"},
                    {"id": "P2", "name": "lib", "folder": 1},
                ]
            ),
        ),
        _case(
            "refused: no full checkout",
            [_rejoin()],
            tables=_world(
                checkouts=[
                    {"id": "K1", "project": "P1", "remotes_json": [_GH]},
                    {
                        "id": "K2",
                        "project": "P2",
                        "remotes_json": [_FULL, "https://h/x/y"],
                    },
                ]
            ),
        ),
        _case(
            "refused: not minted on the alias",
            [_rejoin()],
            log=[_mint("P1"), _put("K1", "P1", (_GH, _FULL))],
        ),
        _case("refused: no mint row", [_rejoin()], log=[_put("K1", "P1", (_GH,))]),
        _case(
            "refused: a project file on a member",
            [_rejoin()],
            tables=_world(
                projects=[
                    *w["projects"],
                    {"id": "P5", "name": "m", "merged_into": "P1"},
                ],
                project_files=[{"file_id": "F1", "project": "P5"}],
            ),
        ),
        _case(
            "joined: only another device's names on the two",
            [_rejoin()],
            tables=_world(
                project_files=[
                    {"file_id": "sync:a:1", "project": "P1"},
                    {"file_id": "heard:b:1", "project": "P2"},
                ],
            ),
        ),
        _case(
            "refused: a declaration at a twin clone",
            [_rejoin()],
            tables=_world(
                checkouts=[
                    *w["checkouts"],
                    {"id": "K3", "project": "P1", "remotes_json": [_GH], "retired": 1},
                ]
            ),
            log=[*_LOG, _r("resolution_joined", {"checkout": "K3", "principal": "u"})],
        ),
        _case(
            "refused: a declaration at a twin of a second alias",
            [_rejoin(twin)],
            tables=_world(checkouts=k3_cd),
            log=[*_LOG, _r("resolution_joined", {"checkout": "K3", "principal": "u"})],
        ),
        _case(
            "a twin of a second alias, no declaration",
            [_rejoin(twin)],
            tables=_world(checkouts=k3_cd),
        ),
        _case(
            "a declaration at a clone of another remote holds nothing",
            [_rejoin()],
            tables=_world(
                checkouts=[
                    *w["checkouts"],
                    {"id": "K3", "project": "P1", "remotes_json": ["gh:o/p"]},
                ]
            ),
            log=[*_LOG, _r("resolution_joined", {"checkout": "K3", "principal": "u"})],
        ),
    ]


def _holds_cases() -> list[dict[str, Any]]:
    return [
        _case("H not held", [_rejoin(), _rejoin()], holds=[]),
        _case(
            "no witness",
            [_rejoin()],
            tables=_world(project_witnesses=[]),
        ),
    ]


def _q(qid: str, checkout: str, **kw: Any) -> dict[str, Any]:
    return {"id": qid, "checkout": checkout, "candidates_json": ["P1", "P2"]} | kw


def _holding_cases() -> list[dict[str, Any]]:
    w = _world()
    on_m2 = [
        *w["checkouts"],
        {"id": "K4", "project": "P2", "machine": "M2", "remotes_json": [_FULL]},
    ]

    def view(path: str, seen: str) -> dict[str, Any]:
        return {
            "checkout": "K4",
            "machine": "M2",
            "path": path,
            "seen_order": 2,
            "last_seen": seen,
        }

    return [
        _case(
            "held by a question on the sighted checkout",
            [_rejoin(), _rejoin()],
            tables=_world(proposals=[_q("Q1", "K1")]),
        ),
        _case(
            "held by a question on the sighted checkout, unresolved",
            [_rejoin()],
            tables=_world(
                checkouts=[
                    {
                        "id": "K1",
                        "project": "P1",
                        "remotes_json": [_GH],
                        "kind": "unresolved",
                    },
                    w["checkouts"][1],
                ],
                proposals=[_q("Q1", "K1")],
            ),
        ),
        _case(
            "held at a view with an empty path",
            [_rejoin()],
            tables=_world(
                checkout_views=[
                    {"checkout": "K1", "path": "/w/alias", "seen_order": 1},
                    {"checkout": "K2", "path": "", "seen_order": 1},
                ],
                proposals=[_q("Q1", "K2")],
            ),
        ),
        _case(
            "held by a question on another checkout seen here",
            [_rejoin(), _rejoin()],
            tables=_world(proposals=[_q("Q1", "K2"), _q("Q2", "K1", kind="import")]),
        ),
        _case(
            "a question on a checkout gone here holds nothing",
            [_rejoin()],
            tables=_world(
                checkout_views=[
                    {"checkout": "K1", "path": "/w/alias", "seen_order": 1},
                    {"checkout": "K2", "path": "/gone/full", "seen_order": 1},
                ],
                proposals=[_q("Q1", "K2")],
            ),
        ),
        _case(
            "held on another machine, seen there",
            [_rejoin()],
            tables=_world(
                checkouts=on_m2,
                checkout_views=[
                    *w["checkout_views"],
                    view("/m2/full", "2026-03-01T00:00:00+00:00"),
                ],
                proposals=[_q("Q1", "K4")],
            ),
        ),
        _case(
            "held on another machine with no view",
            [_rejoin()],
            tables=_world(checkouts=on_m2, proposals=[_q("Q1", "K4", kind="legacy")]),
        ),
        _case(
            "a question on another machine unseen there holds nothing",
            [_rejoin()],
            tables=_world(
                checkouts=on_m2,
                checkout_views=[
                    *w["checkout_views"],
                    view("/m2/full", "2025-01-01T00:00:00+00:00"),
                ],
                proposals=[_q("Q1", "K4")],
            ),
        ),
        _case(
            "questions elsewhere or answered hold nothing",
            [_rejoin()],
            tables=_world(
                projects=[*w["projects"], {"id": "P3", "name": "c"}],
                checkouts=[*w["checkouts"], {"id": "K7", "project": "P3"}],
                proposals=[
                    _q("Q1", "K7"),
                    _q("Q2", "K2", state="answered"),
                    {"id": "Q3", "checkout": None},
                ],
            ),
        ),
    ]


def _planned_cases() -> list[dict[str, Any]]:
    w = _world()
    checkouts = [
        *w["checkouts"],
        {"id": "K3", "project": "P2", "remotes_json": [_FULL], "retired": 1},
        {"id": "K4", "project": "P2", "machine": "M2"},
        {"id": "K5", "project": "P5"},
    ]
    projects = [*w["projects"], {"id": "P5", "name": "m", "merged_into": "P1"}]
    proposals = [
        _q("Q1", "K1"),
        _q("Q2", "K2"),
        _q("Q3", "K3"),
        _q("Q4", "K4"),
        _q("Q5", "K5"),
        _q("Q6", "K2", state="answered"),
    ]
    tables = _world(checkouts=checkouts, projects=projects, proposals=proposals)
    retired = _world(
        checkouts=[
            {"id": "K1", "project": "P1", "retired": 1},
            {"id": "K2", "project": "P2", "retired": 1},
        ],
    )
    return [
        _case(
            "planned",
            [
                ["planned", ["P1"], _LOC, "K1"],
                ["planned", ["P1"], _LOC, None],
                ["planned", ["P2", "P5"], _LOC, None],
                ["planned", ["PX"], _LOC, "K2"],
                ["planned", [], _loc(remotes=[_GH, "https://h/x/y"]), None],
            ],
            tables=tables,
        ),
        _case("planned with no open question", [["planned", ["P1"], _LOC, "K1"]]),
        _case(
            "planned with every checkout retired",
            [["planned", ["P1"], _LOC, None]],
            tables=retired,
        ),
    ]


def _raising_cases() -> list[dict[str, Any]]:
    """The reference's KeyError where a row names a project with no row:
    the port propagates it rather than skips the row. The text is the
    key's repr, the same under every release."""
    w = _world()
    return [
        _case(
            "raised: a remote row naming an unknown project",
            [_rejoin(), ["planned", ["P1"], _LOC, None]],
            tables=_world(
                project_remotes=[
                    *w["project_remotes"],
                    {"project": "PX", "remote_key": _FULL},
                ]
            ),
        ),
        _case(
            "raised: the sighted checkout's project unknown",
            [_rejoin()],
            tables=_world(
                checkouts=[
                    {"id": "K1", "project": "PZ", "remotes_json": [_GH]},
                    w["checkouts"][1],
                ]
            ),
        ),
    ]


def _cases() -> list[dict[str, Any]]:
    return [
        *_keys_cases(),
        *_merge_cases(),
        *_passed_cases(),
        *_refusal_cases(),
        *_holds_cases(),
        *_holding_cases(),
        *_planned_cases(),
        *_raising_cases(),
    ]


def generate() -> dict[str, bytes]:
    header = {"f": "header", "bases": {t: enc(r) for t, r in sorted(_BASES.items())}}
    rows = [_run(c) for c in _cases()]
    ma._clear()
    return {"membership_alias_rejoin.jsonl": jsonl([header, *rows])}
