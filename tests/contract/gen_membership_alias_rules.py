"""Fixtures: the alias rule's helpers (``membership_alias_rules.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership_alias/``. This pins
`_settled`, `_minted_on`, `_first_remotes`, `_committed`, `_declared`,
`_says`, `_moved_into` and `_values` of `membership_alias`, and through
them `_loads`, `_kept`, `_keep` and the memos `_FIRST`, `_SCANNED` and
`_DECLARED`, over the real `Membership` on a recording store
(`_AliasStub`, the `_LogStub` of `gen_membership_shared_heal` given a
``membership_log`` that filters by kinds and by ``seq > since_seq`` as
`Store.membership_log` does, yields its rows one by one, and answers
``store_id`` and ``committed_seq``).

The header holds ``checkout`` (the checkout row a clone is built from,
its ``id`` and ``project`` replaced; spelled by `enc`) and ``tables``
(the store's rows by name, spelled by `enc`). Each case calls
`membership_alias._clear` first, then runs its steps in order over one
model, on a log of ``[kind, payload text]`` rows numbered from 1 and the
store id ``S1``. A step is ``s``, one of:

- ``["settled", pid, tenant]``, ``["first", pid]``,
  ``["minted_on", pid, aliases, fetched]``,
  ``["declared", pid, q, clones, full]`` (clones as ``[id, project]``),
  ``["says", kind, payload text, at, own, [p, q]]`` and
  ``["moved_into", kind, payload text, pid, full]`` (the payload read by
  ``json.loads``; ``at`` and ``own`` as sets), ``["committed", base,
  since, [mint, read, first]]``, ``["values", raw]``: calls, answering
  ``r`` (a set as a sorted list) or ``{"raised": [class, text]}``;
- ``["append", kind, payload]`` (a row written), ``["drop", n]`` (the rows
  past ``n`` rolled back; the next writes take their numbers again),
  ``["commit", base]`` (what ``committed_seq`` answers from then on),
  ``["reopen"]`` (a new store object with the same store id and rows,
  and a new model over it), ``["clear"]`` (`_clear`);

with ``memo`` after a call of ``first`` or ``minted_on`` (`_FIRST`'s
entry for the project: ``[mint, read, first]`` or null) and of
``declared`` (``[pair kept in _DECLARED, _SCANNED's read or null]``), and
``calls``, what the store was asked during the step: ``["log", kinds,
since]``, ``["row", seq]`` for each row yielded, ``["committed"]``, and
the table reads of `gen_membership_core`'s stub.

The last row pins 2,000 drawn `_committed` inputs (`_Lcg`, seed
20261207) by count and the SHA-256 of their answers, one compact JSON
line each, ``[base, since, [mint, read, first], kept]``, joined by line
feeds. Not gated: no answer follows the Python release or the system
(no payload nests near the decoder's limit; those are the robustness
test's).
"""

from __future__ import annotations

import hashlib
import json
from collections.abc import Iterator
from typing import Any

from bettermemory import membership as mm
from bettermemory import membership_alias as ma
from bettermemory.log import LogRow
from bettermemory.membership_rows import _checkout_from

from ._common import jsonl
from .gen_membership_core import _now, _raised, _spelled
from .gen_membership_rows import _CHECKOUT, _PROJECT, _PROPOSAL, enc
from .gen_membership_shared_heal import _LogStub

_SEED = 20261207
_DRAWN = 2000


class _AliasStub(_LogStub):
    """`_LogStub` whose log filters by kinds and ``seq > since_seq``, read
    lazily, with a store id and a committed sequence number."""

    def __init__(self, tables: Any, log: list[list[str]], box: dict[str, Any]) -> None:
        super().__init__(tables, log)
        self.box = box
        self.store_id = "S1"

    def committed_seq(self) -> int | None:
        self._note("committed")
        return self.box["committed"]

    def membership_log(  # type: ignore[override]
        self, kinds: Any = None, *, since_seq: int = 0, checkout: Any = None
    ) -> Iterator[LogRow]:
        return self._rows(None if kinds is None else list(kinds), since_seq)

    def _rows(self, kinds: Any, since: int) -> Iterator[LogRow]:
        self._note("log", kinds, since)
        for i, (k, p) in enumerate(self.log_rows):
            if i + 1 > since and (kinds is None or k in kinds):
                self.log.append(["row", i + 1])
                yield LogRow(i + 1, "t", None, k, p, "", "")


def _model(stub: _AliasStub) -> Any:
    return mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        now=lambda: _now(["2026-03-04T05:06:07", 0]),
    )


def _clone(pair: list[str]) -> Any:
    return _checkout_from(dict(_CHECKOUT, id=pair[0], project=pair[1]), ())


def _set(v: Any) -> Any:
    return None if v is None else sorted(v)


def _found(t: Any) -> Any:
    return None if t is None else [t[0], t[1], _set(t[2])]


def _call(m: Any, s: list[Any]) -> tuple[Any, Any]:
    stub = m._store
    f = s[0]
    if f == "settled":
        return ma._settled(m, s[1], s[2]), None
    if f in ("first", "minted_on"):
        if f == "first":
            r = _set(ma._first_remotes(m, s[1]))
        else:
            r = ma._minted_on(m, s[1], s[2], s[3])
        first: Any = ma._FIRST.get(stub) or {}
        return r, _found(first.get((stub.store_id, s[1])))
    if f == "declared":
        clones = [_clone(c) for c in s[3]]
        full = [_clone(c) for c in s[4]]
        r = ma._declared(m, s[1], s[2], clones, full)
        key = (s[1], s[2], frozenset(c.id for c in (*clones, *full)))
        kept = (stub.store_id, s[1], s[2]) in ma._DECLARED
        scanned: Any = ma._SCANNED.get(stub) or {}
        return r, [kept, scanned.get(key)]
    if f == "says":
        return ma._says(
            m, s[1], json.loads(s[2]), set(s[3]), set(s[4]), tuple(s[5])
        ), None
    if f == "moved_into":
        full = [_clone(c) for c in s[4]]
        return ma._moved_into(m, s[1], json.loads(s[2]), s[3], full), None
    if f == "committed":
        mint, read, first = s[3]
        found = (mint, read, None if first is None else frozenset(first))
        return _found(ma._committed(s[1], s[2], found)), None
    if f == "values":
        return sorted(ma._values(s[1])), None
    raise AssertionError(f)


def _run(case: dict[str, Any], tables: dict[str, Any]) -> dict[str, Any]:
    ma._clear()
    log = [list(r) for r in case.get("log", [])]
    box = {"committed": case.get("committed")}
    t = tables[case.get("tables", "base")]
    m = _model(_AliasStub(t, log, box))
    steps = []
    for s in case["steps"]:
        m._store.log = []
        out: dict[str, Any] = {"s": s}
        if s[0] == "append":
            log.append([s[1], s[2]])
        elif s[0] == "drop":
            del log[s[1] :]
        elif s[0] == "commit":
            box["committed"] = s[1]
        elif s[0] == "reopen":
            m = _model(_AliasStub(t, log, box))
        elif s[0] == "clear":
            ma._clear()
        else:
            try:
                r, memo = _call(m, s)
                out["r"] = r
                if memo is not None or s[0] in ("first", "minted_on"):
                    out["memo"] = memo
            except Exception as e:  # noqa: BLE001
                out["r"] = _raised(e)
            out["calls"] = enc(m._store.log)
        steps.append(out)
    return {
        "case": case["case"],
        "tables": case.get("tables", "base"),
        "committed": case.get("committed"),
        "log": case.get("log", []),
        "steps": steps,
    }


def _p(pid: str, **kw: Any) -> dict[str, Any]:
    return dict(_PROJECT, id=pid, name=pid.lower()) | kw


def _q(
    qid: str, kind: str, candidates: list[str], checkout: str = "K9"
) -> dict[str, Any]:
    return dict(
        _PROPOSAL, id=qid, kind=kind, candidates_json=candidates, checkout=checkout
    )


def _tables() -> dict[str, Any]:
    projects = [
        _p("P1"),
        _p("P2"),
        _p("P3"),
        _p("P4"),
        _p("P5", provisional="Q1"),
        _p("P6", tenant="T"),
        _p("P7", parent="P1"),
        _p("P8", folder=1),
        _p("P9", boundary=1),
        _p("P10", merged_into="P2"),
        _p("P11", merged_into="P1"),
        _p("P12", tenant="T", provisional="Q1"),
    ]
    proposals = [
        _q("Q1", "first_sight", ["P1", "P2"]),
        _q("Q2", "import", ["P1", "P2"]),
        _q("Q3", "legacy", ["P1", "P2"]),
        _q("Q4", "first_sight", ["P1", "P10"]),
        _q("Q5", "first_sight", ["P1", "P3"]),
        _q("Q6", "duplicate_checkout", ["P2", "P1", "P4"]),
        _q("Q7", "first_sight", ["P11", "P2"]),
        _q("Q8", "first_sight", []),
    ]
    return {
        "base": {"projects": projects, "proposals": proposals},
        "empty": {},
    }


def _r(kind: str, payload: Any) -> list[str]:
    return [kind, json.dumps(payload)]


def _mint(pid: str) -> list[str]:
    return _r("project_minted", {"project": pid, "name": pid.lower()})


def _put(kid: str, pid: Any, remotes: Any = ("gh:a/b",), **kw: Any) -> list[str]:
    row: dict[str, Any] = {"id": kid, "project": pid}
    if remotes is not None:
        row["remotes_json"] = list(remotes) if isinstance(remotes, tuple) else remotes
    return _r("checkout_put", {"checkout": row | kw})


_GH = ["gh:a/b"]
_FULL = ["https://h/a/b"]


def _first_cases() -> list[dict[str, Any]]:
    late = [
        _put("K0", "P1", ("early",)),
        _r("project_merged", {"project": "P1", "into": "P2"}),
        _r("project_reparented", {"project": "P1", "parent": "P3"}),
        _mint("P2"),
        _r("project_minted", {"project": ["P1"]}),
        _r("project_minted", {"projects": "P1"}),
        _r("project_minted", {"project": "P10", "note": "P1"}),
        ["project_minted", '{"project": "P1"'],
        ["project_minted", '["P1"]'],
        _mint("P1"),
        _put("K2", "P2", ("other",)),
        _r("checkout_put", {"checkout": "P1"}),
        _r("checkout_put", {"checkout": {"id": "K3", "project": "P2", "x": "P1"}}),
        _r("checkout_put", {"checkout": ["P1"]}),
        _put("K1", "P1", ["gh:a/b", ["x", {"k": "y", "n": 1}], None, 2, True]),
        _put("K4", "P1", ("later",)),
    ]
    cases: list[dict[str, Any]] = [
        {
            "case": "first found, then kept",
            "log": [_mint("P1"), _put("K1", "P1")],
            "steps": [
                ["first", "P1"],
                ["first", "P1"],
                ["minted_on", "P1", _GH, _FULL],
            ],
        },
        {
            "case": "mint late, other kinds and payloads passed over",
            "log": late,
            "steps": [["first", "P1"], ["first", "P2"], ["first", "P10"]],
        },
        {
            "case": "no mint yet, then a mint, then a checkout row",
            "log": [_mint("P2"), _put("K2", "P2")],
            "steps": [
                ["first", "P1"],
                ["first", "P1"],
                ["append", *_mint("P1")],
                ["first", "P1"],
                ["append", *_put("K5", "P2")],
                ["first", "P1"],
                ["append", *_put("K1", "P1", ("gh:x/y", "https://h/x/y"))],
                ["minted_on", "P1", ["gh:x/y"], _FULL],
                ["minted_on", "P1", ["gh:x/y"], ["https://h/x/y"]],
                ["minted_on", "P1", ["gh:q/r"], []],
            ],
        },
        {
            "case": "remotes spelled otherwise",
            "log": [
                _mint("P1"),
                _put("K1", "P1", None),
                _mint("P2"),
                _put("K2", "P2", "gh:a/b"),
                _mint("P3"),
                _put("K3", "P3", {"a": "gh:a/b", "gh:keys": 5}),
                _mint("P4"),
                _put("K4", "P4", [[["deep"]], {"m": ["gh:a/b"]}]),
                _mint("P5"),
                _put("K5", "P5", 7),
            ],
            "steps": [
                ["first", "P1"],
                ["minted_on", "P1", _GH, []],
                ["first", "P2"],
                ["first", "P3"],
                ["first", "P4"],
                ["first", "P5"],
                ["minted_on", "P3", _GH, []],
                ["minted_on", "P3", ["gh:keys"], []],
                ["minted_on", "P4", _GH, ["deep"]],
                ["minted_on", "P9", _GH, []],
            ],
        },
        {
            "case": "ids that need escaping",
            "log": [
                _r("project_minted", {"project": "P\u00e9"}),
                _r(
                    "checkout_put",
                    {"checkout": {"project": "P\u00e9", "remotes_json": ["r"]}},
                ),
                ["project_minted", '{"project": "P\u00e9"}'],
                [
                    "checkout_put",
                    '{"checkout": {"project": "P\u00e9", "remotes_json": ["s"]}}',
                ],
                _r("project_minted", {"project": 'P"q'}),
                _put("K1", 'P"q', ("t",)),
            ],
            "steps": [["first", "P\u00e9"], ["first", 'P"q'], ["first", "P\\u00e9"]],
        },
        {
            # A checkout row whose text spells the id otherwise than
            # json.dumps quotes it (raw non-ASCII, or an escape of an ASCII
            # character) is passed over, though its loaded project equals it.
            "case": "checkout rows spelling the id otherwise",
            "log": [
                _r("project_minted", {"project": "P\u00e9"}),
                [
                    "checkout_put",
                    '{"checkout": {"project": "P\u00e9", "remotes_json": ["x"]}}',
                ],
                _mint("P1"),
                [
                    "checkout_put",
                    '{"checkout": {"project": "P\\u0031", "remotes_json": ["x"]}}',
                ],
                _put("K1", "P1", ("y",)),
            ],
            "steps": [["first", "P\u00e9"], ["first", "P1"]],
        },
        {
            # The same for the mint rows: the first mint found is the one
            # whose text holds the id as json.dumps quotes it.
            "case": "mint rows spelling the id otherwise",
            "log": [
                ["project_minted", '{"project": "P\\u0031"}'],
                _put("K0", "P1", ("x",)),
                ["project_minted", '{"project": "P\u00e9"}'],
                _r(
                    "checkout_put",
                    {"checkout": {"project": "P\u00e9", "remotes_json": ["x"]}},
                ),
                _mint("P1"),
                _put("K1", "P1", ("y",)),
                _r("project_minted", {"project": "P\u00e9"}),
                _r(
                    "checkout_put",
                    {"checkout": {"project": "P\u00e9", "remotes_json": ["y"]}},
                ),
            ],
            "steps": [["first", "P1"], ["first", "P\u00e9"]],
        },
    ]
    return cases


def _committed_cases() -> list[dict[str, Any]]:
    log = [_mint("P1"), _mint("P2"), _put("K2", "P2"), _put("K1", "P1")]
    return [
        {
            "case": "committed: every row (None)",
            "log": log,
            "steps": [["first", "P1"]],
        },
        {
            "case": "committed: the mint is past it",
            "committed": 0,
            "log": log,
            "steps": [["first", "P1"], ["first", "P1"]],
        },
        {
            "case": "committed: the first row is past it",
            "committed": 2,
            "log": log,
            "steps": [
                ["first", "P1"],
                ["drop", 2],
                ["append", *_put("K7", "P1", ("rolled",))],
                ["first", "P1"],
                ["commit", None],
                ["first", "P1"],
                ["first", "P1"],
            ],
        },
        {
            "case": "committed: before where the read began",
            "log": [_mint("P2"), _mint("P3")],
            "steps": [
                ["first", "P1"],
                ["commit", 1],
                ["append", *_mint("P1")],
                ["first", "P1"],
                ["commit", 3],
                ["first", "P1"],
            ],
        },
        {
            "case": "committed: the read stops at it, the rows rolled back",
            "committed": 3,
            "log": [_mint("P1"), _put("K2", "P2"), _put("K3", "P3"), _put("K4", "P4")],
            "steps": [
                ["first", "P1"],
                ["drop", 3],
                ["append", *_put("K1", "P1", ("after",))],
                ["first", "P1"],
            ],
        },
        {
            "case": "committed: a rolled-back mint's id minted again",
            "committed": 1,
            "log": [_mint("P2"), _mint("P1"), _put("K1", "P1", ("lost",))],
            "steps": [
                ["first", "P1"],
                ["drop", 1],
                ["append", *_mint("P3")],
                ["append", *_mint("P1")],
                ["append", *_put("K1", "P1", ("kept",))],
                ["commit", None],
                ["first", "P1"],
            ],
        },
        {
            "case": "reopened store and clear start empty",
            "log": [_mint("P1"), _put("K1", "P1")],
            "steps": [
                ["first", "P1"],
                ["first", "P1"],
                ["reopen"],
                ["first", "P1"],
                ["clear"],
                ["first", "P1"],
            ],
        },
    ]


_C = [["K1", "P1"]]
_F = [["K2", "P2"]]


def _decl(name: str, rows: list[list[str]], **kw: Any) -> dict[str, Any]:
    case: dict[str, Any] = {
        "case": name,
        "log": rows,
        "steps": [["declared", "P1", "P2", _C, _F]],
    }
    case.update(kw)
    return case


def _declared_cases() -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    # resolution_joined and resolution_new: a principal and a checkout of `at`.
    for kind in ("resolution_joined", "resolution_new"):
        for payload in (
            {"checkout": "K1", "principal": "u"},
            {"checkout": "K2", "principal": None},
            {"checkout": "K7", "principal": "u"},
            {"checkout": "K1", "rule": "join"},
            {"checkout": "K1", "reason": "declared_x"},
            {"principal": "u"},
            {"checkout": 5, "principal": "u"},
            {"checkout": ["K1"], "principal": "u"},
            {"checkout": {"K1": 1}, "principal": "u"},
        ):
            out.append(_decl(f"{kind} {json.dumps(payload)}", [_r(kind, payload)]))
    # project_file_bound: the evidence names a declaration, a checkout of `at`.
    for payload in (
        {"checkout": "K2", "evidence": "declaration:u"},
        {"checkout": "K2", "evidence": "declared"},
        {"checkout": "K2", "evidence": ["declaration:u"]},
        {"checkout": "K2", "evidence": {"declaration": 0}},
        {"checkout": "K2", "evidence": "", "by": "declaration"},
        {"checkout": "K7", "evidence": "declaration"},
        {"checkout": ["K2"], "evidence": "declaration"},
        {"checkout": ["K2"], "evidence": "rule"},
    ):
        out.append(
            _decl(
                f"project_file_bound {json.dumps(payload)}",
                [_r("project_file_bound", payload)],
            )
        )
    # project_merged and project_unmerged: the project one of them is in.
    for kind in ("project_merged", "project_unmerged"):
        for payload in (
            {"project": "P1", "evidence": "declaration:u"},
            {"project": "P2", "evidence": "declaration"},
            {"project": "P3", "evidence": "declaration"},
            {"project": "P1", "evidence": "rule:declared"},
            {"project": "P1", "evidence": None, "note": "declaration"},
            {"project": {"a": 1}, "evidence": "declaration"},
            {"project": ["P1"], "evidence": "x", "declared": 1},
        ):
            out.append(_decl(f"{kind} {json.dumps(payload)}", [_r(kind, payload)]))
    # proposal_answered: by a declaration; the question's kind and candidates.
    for payload in (
        {"proposal": "Q1", "by": "declaration:u"},
        {"proposal": "Q2", "by": "declaration:u", "checkout": "K1"},
        {"proposal": "Q3", "by": "declaration:u", "checkout": "K1"},
        {"proposal": "Q4", "by": "declaration:u"},
        {"proposal": "Q5", "by": "declaration:u"},
        {"proposal": "Q5", "by": "declaration:u", "checkout": "K1"},
        {"proposal": "Q5", "by": "declaration:u", "checkout": "K2"},
        {"proposal": "Q6", "by": "declaration:u"},
        {"proposal": "Q7", "by": "declaration:u"},
        {"proposal": "Q8", "by": "declaration:u"},
        {"proposal": "Q99", "by": "declaration:u", "checkout": "K1"},
        {"proposal": None, "by": "declaration:u"},
        {"proposal": 5, "by": "declaration:u"},
        {"proposal": "Q1", "by": "user", "principal": "u"},
        {"proposal": "Q1", "by": ["declaration"]},
        {"proposal": "Q5", "by": "declaration", "checkout": ["K1"]},
        {"proposal": "Q1", "by": "declaration", "checkout": ["K1"]},
        {"proposal": "Q99", "by": "declaration", "checkout": ["K1"]},
    ):
        out.append(
            _decl(
                f"proposal_answered {json.dumps(payload)}",
                [_r("proposal_answered", payload)],
            )
        )
    # home_put: a move into P of a record written at a full-URL clone.
    for home in (
        {"rule": "declaration:u:move", "checkout": "K2", "project": "P1"},
        {"rule": "heal|declaration:u:move", "checkout": "K2", "project": "P1"},
        {"rule": "declaration:u:move|heal", "checkout": "K2", "project": "P1"},
        {"rule": "declaration:u:put", "checkout": "K2", "project": "P1"},
        {"rule": "declaration:u:move", "checkout": "K1", "project": "P1"},
        {"rule": "declaration:u:move", "checkout": "K2", "project": "P2"},
        {"rule": "declaration:u:move", "checkout": "K2", "project": "P11"},
        {"rule": "declaration:u:move", "checkout": "K2", "project": "P10"},
        {"rule": "declaration:u:move", "checkout": "K2"},
        {"rule": ["declaration:u:move"], "checkout": "K2", "project": "P1"},
        {"rule": "declaration:move", "checkout": "K2", "project": "P1"},
        {"rule": "declaration:u:move", "checkout": ["K2"], "project": "P1"},
        {"rule": "x:move", "checkout": ["K2"], "project": "P1"},
    ):
        out.append(
            _decl(f"home_put {json.dumps(home)}", [_r("home_put", {"home": home})])
        )
    out += [
        _decl(
            "home_put home not a dict", [_r("home_put", {"home": "declaration:u:move"})]
        ),
        _decl(
            "no mark passes the row over",
            [_r("project_merged", {"project": "P1", "evidence": "rule"})],
        ),
        _decl(
            "a kind not read",
            [_r("checkout_registered", {"checkout": "K1", "principal": "u"})],
        ),
        _decl(
            "unreadable payload",
            [["resolution_joined", '{"checkout": "K1", "principal": "u"']],
        ),
        _decl(
            "payload not a dict",
            [["resolution_joined", '["principal", "declaration"]']],
        ),
        _decl(
            "the first that says stops the read",
            [
                _r("resolution_joined", {"checkout": "K7", "principal": "u"}),
                _r("home_put", {"home": {"rule": "x"}}),
                _r("resolution_new", {"checkout": "K2", "principal": "u"}),
                _r("resolution_joined", {"checkout": ["K1"], "principal": "u"}),
            ],
        ),
        _decl(
            "a raise stops the read",
            [
                _r("resolution_joined", {"checkout": ["K1"], "principal": "u"}),
                _r("resolution_new", {"checkout": "K2", "principal": "u"}),
            ],
        ),
        {
            "case": "scanned: the next judgment reads the rows written since",
            "log": [
                _r("resolution_joined", {"checkout": "K7", "principal": "u"}),
                _r("project_merged", {"project": "P3", "evidence": "declaration"}),
            ],
            "steps": [
                ["declared", "P1", "P2", _C, _F],
                ["declared", "P1", "P2", _C, _F],
                ["declared", "P1", "P2", _C, []],
                ["declared", "P1", "P2", [["K1", "P3"]], _F],
                ["append", *_r("checkout_put", {"checkout": {"id": "K1"}})],
                ["append", *_r("resolution_new", {"checkout": "K8", "principal": "u"})],
                ["declared", "P1", "P2", _C, _F],
                ["append", *_r("resolution_new", {"checkout": "K1", "principal": "u"})],
                ["declared", "P1", "P2", _C, _F],
                ["declared", "P1", "P2", _C, _F],
                ["declared", "P2", "P1", _C, _F],
                ["declared", "P1", "P2", _C, []],
            ],
        },
        {
            "case": "scanned: up to the last row committed",
            "committed": 1,
            "log": [
                _r("resolution_joined", {"checkout": "K7", "principal": "u"}),
                _r("resolution_joined", {"checkout": "K8", "principal": "u"}),
                _r("resolution_joined", {"checkout": "K9", "principal": "u"}),
            ],
            "steps": [
                ["declared", "P1", "P2", _C, _F],
                ["drop", 1],
                ["append", *_r("resolution_new", {"checkout": "K1", "principal": "u"})],
                ["commit", None],
                ["declared", "P1", "P2", _C, _F],
            ],
        },
        {
            "case": "scanned: committed before where the read began",
            "log": [_r("resolution_joined", {"checkout": "K7", "principal": "u"})] * 3,
            "steps": [
                ["declared", "P1", "P2", _C, _F],
                ["commit", 1],
                [
                    "append",
                    *_r("resolution_joined", {"checkout": "K7", "principal": "u"}),
                ],
                ["declared", "P1", "P2", _C, _F],
                ["commit", 0],
                ["declared", "P1", "P2", _C, _F],
            ],
        },
        {
            "case": "declared: a rolled-back declaration stays kept",
            "committed": 1,
            "log": [
                _r("resolution_joined", {"checkout": "K7", "principal": "u"}),
                _r("resolution_joined", {"checkout": "K1", "principal": "u"}),
            ],
            "steps": [
                ["declared", "P1", "P2", _C, _F],
                ["drop", 1],
                ["commit", None],
                ["declared", "P1", "P2", _C, _F],
                ["reopen"],
                ["declared", "P1", "P2", _C, _F],
                ["clear"],
                ["declared", "P1", "P2", _C, _F],
            ],
        },
        {
            "case": "declared: a reopened store keeps the pair, not the read",
            "log": [_r("resolution_joined", {"checkout": "K7", "principal": "u"})],
            "steps": [
                ["declared", "P1", "P2", _C, _F],
                ["reopen"],
                ["declared", "P1", "P2", _C, _F],
                [
                    "append",
                    *_r("resolution_joined", {"checkout": "K2", "principal": "u"}),
                ],
                ["declared", "P1", "P2", _C, _F],
                ["reopen"],
                ["declared", "P1", "P2", [], []],
            ],
        },
    ]
    return out


def _direct_cases() -> list[dict[str, Any]]:
    at, own = ["K1", "K2"], ["P1", "P2"]

    def say(
        kind: str, payload: str, k: Any = at, p: Any = own, both: Any = ("P1", "P2")
    ) -> list[Any]:
        return ["says", kind, payload, k, p, list(both)]

    q1 = '{"proposal": "Q1", "by": "declaration"}'
    says = [
        say("resolution_joined", '{"principal": 0, "checkout": "K2"}'),
        say("resolution_new", '{"checkout": "K2"}'),
        say("project_merged", '{"project": "P2", "evidence": "x declaration"}'),
        say("project_merged", '{"project": "P2", "evidence": "declaration"}', p=[]),
        say("proposal_answered", q1, [], []),
        say("proposal_answered", q1, [], [], ("P2", "P1")),
        say("proposal_answered", q1, [], [], ("P1", "P1")),
        say("proposal_answered", q1, [], [], ("P1", "P3")),
        say(
            "proposal_answered",
            '{"proposal": "Q4", "by": "declaration"}',
            [],
            [],
            ("P1", "P10"),
        ),
        say(
            "proposal_answered",
            '{"proposal": "Q7", "by": "declaration"}',
            [],
            [],
            ("P11", "P2"),
        ),
        say("proposal_answered", '{"proposal": "Q8", "by": "declaration"}', [], []),
        say("proposal_answered", '{"proposal": "Q2", "by": "declaration"}', [], []),
        say("proposal_answered", '{"proposal": "Q1", "by": 0}', [], []),
        say(
            "proposal_answered", '{"proposal": "Q1", "by": "\\u001declaration"}', [], []
        ),
        say(
            "proposal_answered",
            '{"proposal": "Q1", "by": ["\\u001declaration"]}',
            [],
            [],
        ),
        say(
            "proposal_answered", '{"proposal": "Q1", "by": {"declaration": 1}}', [], []
        ),
        say("proposal_answered", '{"proposal": ["Q1"], "by": "declaration"}', [], []),
        say("proposal_answered", '{"proposal": 1.5, "by": "declaration"}', [], []),
        say("proposal_answered", '{"proposal": true, "by": "declaration"}', [], []),
        say("project_file_bound", '{"evidence": "declaration", "checkout": null}'),
        say("project_file_bound", '{"evidence": true, "checkout": "K1"}'),
        say("project_file_bound", '{"evidence": 1e300, "checkout": "K1"}'),
        say("home_put", '{"principal": "u", "checkout": "K1"}'),
        say("Resolution_joined", '{"principal": "u", "checkout": "K1"}'),
    ]

    def mv(home: Any, pid: str, full: Any = _F, kind: str = "home_put") -> list[Any]:
        return ["moved_into", kind, json.dumps({"home": home}), pid, full]

    mine = {"rule": "declaration:u:move", "checkout": "K2", "project": "P1"}
    moved = [
        mv(mine, "P1"),
        mv(mine, "P11"),
        mv(dict(mine, project=""), ""),
        mv({"rule": "declaration:u:move", "checkout": "K2"}, ""),
        mv(dict(mine, rule="a|b|declaration::move"), "P1"),
        mv(dict(mine, rule="declaration:u:move|"), "P1"),
        mv(mine, "P1", []),
        mv(dict(mine, checkout={"K2": 1}), "P1", []),
        mv(dict(mine, checkout=2), "P1"),
        mv(dict(mine, project=7), "7"),
        mv(dict(mine, project=0), "0"),
        mv([], "P1"),
        ["moved_into", "home_put", "{}", "P1", _F],
        mv(mine, "P1", _F, "home_puts"),
    ]
    settled = [["settled", f"P{i}", t] for i in range(1, 13) for t in (None, "T")]
    settled.append(["settled", "P99", None])
    committed = [
        ["committed", None, 5, [3, 9, ["a"]]],
        ["committed", None, 0, [None, 0, None]],
        ["committed", 4, 5, [3, 9, ["a"]]],
        ["committed", 5, 5, [6, 9, None]],
        ["committed", 5, 5, [6, 9, ["a"]]],
        ["committed", 5, 0, [5, 9, ["a"]]],
        ["committed", 5, 0, [5, 5, ["a"]]],
        ["committed", 5, 0, [5, 9, None]],
        ["committed", 5, 0, [5, 3, None]],
        ["committed", 5, 0, [None, 9, None]],
        ["committed", 5, 0, [None, 9, []]],
        ["committed", 0, 0, [None, 0, None]],
        ["committed", -1, -2, [None, -1, None]],
    ]
    values = [
        ["values", None],
        ["values", "a"],
        ["values", ""],
        ["values", 5],
        ["values", ["a", "b", "a", ["c", ["d"]], {"k": "e", "f": [1, None, True]}]],
        ["values", {"key-only": {}, "v": []}],
    ]
    return [
        {"case": "says", "steps": says},
        {"case": "moved_into", "steps": moved},
        {"case": "settled", "steps": settled},
        {"case": "committed", "tables": "empty", "steps": committed},
        {"case": "values", "tables": "empty", "steps": values},
    ]


class _Lcg:
    """A 64-bit linear congruential generator, the same in the Rust test."""

    def __init__(self, seed: int) -> None:
        self.x = seed

    def next(self, bound: int) -> int:
        self.x = (self.x * 6364136223846793005 + 1442695040888963407) % 2**64
        return (self.x >> 33) % bound


_FIRSTS: list[Any] = [[], ["a"], ["a", "b"]]


def _drawn() -> dict[str, Any]:
    g = _Lcg(_SEED)
    lines = []
    for _ in range(_DRAWN):
        base = None if g.next(4) == 0 else g.next(10)
        since = g.next(10)
        mint = None if g.next(3) == 0 else g.next(10)
        read = g.next(10)
        first = None if g.next(2) == 0 else _FIRSTS[g.next(3)]
        found = (mint, read, None if first is None else frozenset(first))
        kept = _found(ma._committed(base, since, found))
        line = [base, since, [mint, read, first], kept]
        lines.append(json.dumps(line, separators=(",", ":")))
    text = "\n".join(lines)
    return {
        "case": "drawn committed",
        "seed": _SEED,
        "count": _DRAWN,
        "sha256": hashlib.sha256(text.encode()).hexdigest(),
    }


def _cases() -> list[dict[str, Any]]:
    return [*_first_cases(), *_committed_cases(), *_declared_cases(), *_direct_cases()]


def generate() -> dict[str, bytes]:
    tables = _tables()
    header = {
        "f": "header",
        "checkout": enc(_CHECKOUT),
        "tables": {k: _spelled(v) for k, v in tables.items()},
    }
    rows = [_run(c, tables) for c in _cases()]
    ma._clear()
    return {"membership_alias_rules.jsonl": jsonl([header, *rows, _drawn()])}
