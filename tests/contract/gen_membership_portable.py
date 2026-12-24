"""Fixtures: `membership_portable` (``membership_portable.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership/portable.rs``. This pins
`portable_identity`, `export_document`, `import_identity` (with
`_imported_before`, `_evidence_checkout` and `_import_line`) and
`import_home` over the real `Membership` on the recording store of
`gen_membership_shared_ask` (`_Stub`), with a fixed clock and a liveness
that answers ``live`` for the case's paths and ``gone`` for any other.

Each case holds ``f`` (``identity``, ``document``, ``import`` or
``home``), its store as ``tables``, or as the header's ``world`` with the
tables it replaces (``x``), ``log`` (``[kind, payload]`` pairs that
``membership_log`` answers), ``live``, its arguments, and what it gave:
``o`` the answer or ``{"raised": [class, text]}``, and ``calls`` the store
calls in order. A checkout row is spelled as the header's row ``base`` with
the columns that differ (``$k``). The last cases are drawn by the generator of
`gen_membership_rows` (`_Lcg`) over small stores: merged projects, chains
with a circle, boundaries, provisional projects, one commit in two
spellings, checkouts of two machines. Not gated: no answer follows the
Python release or the system.
"""

from __future__ import annotations

import json
from datetime import datetime, timezone
from typing import Any

from bettermemory import membership as mm
from bettermemory.membership_records import ImportedProject, PortableIdentity

from ._common import jsonl
from .gen_membership_core import _raised, _spelled
from .gen_membership_rows import _Lcg, enc
from .gen_membership_shared_ask import _bases, _k, _p, _q, _Stub, _v, _z

_NOW = datetime(2026, 3, 4, 5, 6, 7, tzinfo=timezone.utc)
_REMOTES = ["example.test/a/one", "example.test/a/two", "local:/srv/r", "z.test/b"]


def _c(n: int) -> str:
    return f"{n:02x}" * 20


def _w(project: str, commit: str, arrival: int) -> dict[str, Any]:
    return {
        "project": project,
        "commit_id": commit,
        "arrival": arrival,
        "source": "sighting",
        "fingerprint": None,
    }


def _r(project: str, key: str) -> dict[str, Any]:
    return {"project": project, "remote_key": key}


def _f(file_id: str, project: str) -> dict[str, Any]:
    return {"file_id": file_id, "project": project, "evidence": "seen"}


def _h(record: str, project: str, kind: str = "memory") -> dict[str, Any]:
    return {
        "record_id": record,
        "kind": kind,
        "project": project,
        "checkout": None,
        "rule": "x",
        "decided": "2026-01-01T00:00:00Z",
    }


_WORLD: dict[str, Any] = {
    "projects": [
        _p("P1"),
        _p("P2", parent="P1", folder=1),
        _p("P3", merged_into="P2"),
        _p("P4", parent="P1", boundary=1, tenant="P4"),
        _p("P5", provisional="indeterminate"),
        _p("P6", parent="P4", tenant="P4"),
        _p("P7", name='a "name"\n of one'),
    ],
    "project_files": [_f("F1", "P1"), _f("F3", "P3"), _f("F4", "P4"), _f("F7", "P7")],
    "project_witnesses": [
        _w("P1", _c(1), 1),
        _w("P3", _c(3), 2),
        _w("P2", _c(2).upper(), 3),
        _w("P4", _c(4), 4),
        _w("P5", _c(5), 5),
        _w("P6", _c(6), 6),
        _w("P7", _c(7), 7),
        _w("P1", _c(7), 8),
        _w("P1", "abc123", 9),
    ],
    "project_remotes": [
        _r("P1", _REMOTES[0]),
        _r("P3", _REMOTES[1]),
        _r("P2", _REMOTES[2]),
        _r("P4", _REMOTES[3]),
        _r("P7", _REMOTES[0]),
    ],
    "checkouts": [
        _k("K1", "P1", retired=1),
        _k("K2", "P1", machine="M2"),
        _k("K3", "P1"),
        _k("K4", "P1"),
        _k("K5", "P3"),
        _k("K7", "P7", machine="M2"),
    ],
    "checkout_views": [_v("K3", "/w/3"), _v("K4", "/w/4"), _v("K5", "/w/5")],
    "homes": [
        _h("R3", "P3"),
        _h("R1", "P6"),
        _h("R2", "global"),
        _h("R5", "P99"),
        _h("R4", "P1", "episode"),
    ],
}


def _i(name: str = "their one", **kw: Any) -> dict[str, Any]:
    return {
        "name": name,
        "file_ids": [],
        "witnesses": [],
        "remotes": [],
        "folder": False,
        "boundary": False,
        "parent": None,
    } | kw


def _identity(raw: dict[str, Any]) -> PortableIdentity:
    return PortableIdentity(
        name=raw["name"],
        file_ids=tuple(raw["file_ids"]),
        witnesses=tuple(raw["witnesses"]),
        remotes=tuple(raw["remotes"]),
        folder=raw["folder"],
        boundary=raw["boundary"],
        parent=raw["parent"],
    )


def _marker(raw: dict[str, Any], store: str | None) -> str:
    return f"import:{store or 'unknown'}:{_identity(raw).digest()}"


def _minted(reason: Any, project: Any) -> list[str]:
    return ["project_minted", json.dumps({"reason": reason, "project": project})]


def _said(i: ImportedProject) -> dict[str, Any]:
    return {
        "project": i.project,
        "rule": i.rule,
        "codes": [[q, list(c)] for q, c in i.codes.items()],
        "proposals": list(i.proposals),
    }


def _tables(case: dict[str, Any]) -> dict[str, Any]:
    own = case.get("tables")
    return own if own is not None else _WORLD | case.get("x", {})


def _run(case: dict[str, Any]) -> dict[str, Any]:
    stub = _Stub(_tables(case), case.get("log", []))
    stub.membership_store_id = "S1"  # type: ignore[attr-defined]
    live = case.get("live", [])
    m = mm.Membership(
        stub,  # type: ignore[arg-type]
        "M1",
        now=lambda: _NOW,
        liveness=lambda k, v: "live" if v.path in live else "gone",
    )
    out = dict(case)
    key = "tables" if "tables" in case else "x"
    out[key] = _spelled(case.get(key, {}))
    f = case["f"]
    try:
        if f == "identity":
            o: Any = m.portable_identity(case["p"], parent=case.get("at")).to_json()
        elif f == "document":
            o = m.export_document(case["ids"])
        elif f == "import":
            o = _said(
                m.import_identity(
                    _identity(case["i"]),
                    source=case["source"],
                    source_store=case["store"],
                    parent=case["parent"],
                    wall=case.get("wall"),
                    split=case.get("split", False),
                    tags=case.get("tags", ()),
                )
            )
        elif f == "home":
            to = case["to"]
            o = m.import_home(
                case["record"],
                case["kind"],
                None if to is None else ImportedProject(to, "import:F"),
                source=case["source"],
                source_store=case["store"],
            )
        else:
            raise AssertionError(f)
        out["o"] = enc(o)
    except Exception as e:  # noqa: BLE001
        out["o"] = _raised(e)
    out["calls"] = enc(stub.log)
    return _z(out)


def _import(i: dict[str, Any], **kw: Any) -> dict[str, Any]:
    base = {"f": "import", "i": i, "source": "laptop", "store": "S9", "parent": None}
    return base | kw


def _import_cases() -> list[dict[str, Any]]:
    one, two, local, _ = _REMOTES
    both = _i(witnesses=[_c(1)], remotes=[one])
    asked = _i(witnesses=[_c(3)])
    mark = _marker(asked, "S9")
    question = _q(
        "Q1", "K5", "import", ["P2"], evidence_json={"imported_project": "P1"}
    )
    other = _q("Q2", "K5", "import", ["P2"], evidence_json={"imported_project": "P7"})
    legacy = _q("Q3", "K5", "legacy", ["P2"], evidence_json={"imported_project": "P1"})
    none = _q("Q4", "K5", "import", ["P2"], evidence_json={})
    many = [_c(n) for n in range(16, 80)]
    empty = {"projects": [*_WORLD["projects"], _p("P8")]}
    wall = _marker(_i(boundary=True), "S9")
    return [
        # Silent: a file id, or history and a remote together.
        _import(_i(file_ids=["F1"])),
        _import(_i(file_ids=["F3"])),
        _import(_i(file_ids=["F1", "F0"], witnesses=[_c(9)])),
        _import(_i(file_ids=["F1"], witnesses=[_c(1), _c(3)])),
        _import(both),
        _import(_i(witnesses=[_c(1).upper()], remotes=[one])),
        _import(_i(witnesses=[_c(2)], remotes=[two])),
        _import(_i(witnesses=[_c(2)], remotes=[local])),
        # The file says one project and the commits another.
        _import(_i(file_ids=["F1"], witnesses=[_c(3)])),
        _import(_i(file_ids=["F1"], witnesses=[_c(3)]), live=["/w/4", "/w/5"]),
        # Several, or one witness.
        _import(_i(file_ids=["F1", "F3"])),
        _import(_i(file_ids=["F1", "F3", "F7"], witnesses=[_c(1)], remotes=[one])),
        _import(_i(witnesses=[_c(7)], remotes=[one]), live=["/w/3", "/w/4"]),
        _import(_i(witnesses=[_c(1)])),
        _import(_i(witnesses=[_c(1)]), live=["/w/4"]),
        _import(_i(witnesses=[_c(1)]), live=["/w/3", "/w/4"]),
        _import(_i(remotes=[one])),
        _import(_i(remotes=[two], folder=True)),
        _import(asked, live=["/w/5"]),
        _import(_i(witnesses=[_c(7)]), source='a "disk"\n', store=None),
        # None: a project no checkout is asked about.
        _import(_i()),
        _import(_i(name="", folder=True, boundary=True)),
        _import(_i(file_ids=["F9", "F8"], witnesses=[_c(9), _c(8)], remotes=["x.t/q"])),
        _import(_i(witnesses=many)),
        _import(_i(witnesses=["abc"])),
        # A project with no checkout is asked about nowhere.
        _import(_i(remotes=[_REMOTES[3]]), parent="P1"),
        _import(_i(file_ids=["F4"])),
        # Across a boundary, and with a parent.
        _import(_i(file_ids=["F4"]), parent="P4"),
        _import(_i(witnesses=[_c(6)]), parent="P4"),
        _import(_i(witnesses=[_c(6)]), parent="P6"),
        _import(_i(file_ids=["F1"]), parent="P4"),
        _import(_i(file_ids=["F1"]), parent="P1"),
        _import(_i(boundary=True), parent="P3"),
        _import(_i(), parent="P9"),
        _import(_i(), parent="global"),
        # In a boundary it has no parent to say, or in one that is none here.
        _import(_i(witnesses=[_c(1)], remotes=[one]), wall="P4"),
        _import(_i(witnesses=[_c(6)]), wall="P4"),
        _import(_i(witnesses=[_c(6)], file_ids=["F0"]), wall="P4", parent="P6"),
        _import(_i(witnesses=[_c(1)], remotes=[one]), wall="P1"),
        _import(_i(file_ids=["F1"]), wall="P1"),
        _import(_i(), wall="P9"),
        _import(asked, wall="P4", log=[_minted(mark, "P6"), _minted(mark, "P1")]),
        _import(asked, wall="P4", log=[_minted(mark, "P1")]),
        _import(_i(boundary=True), wall="P4", log=[_minted(wall, "P1")]),
        _import(_i(boundary=True), log=[_minted(wall, "P1"), _minted(wall, "P99")]),
        # Another there shows the same.
        _import(both, split=True, live=["/w/3"]),
        _import(_i(file_ids=["F1"], witnesses=[_c(1)], remotes=[one]), split=True),
        _import(_i(remotes=["x.t/q"]), split=True),
        _import(asked, split=True, log=[_minted(mark, "P1")]),
        # Known by a tag, whatever it shows, and else as it was marked before.
        _import(both, split=True, tags=["a1", "a2"]),
        _import(both, tags=["a1"], log=[_minted("import:S9:a1", "P7")]),
        _import(
            asked,
            tags=["a1", "a2"],
            log=[
                _minted("import:S9:a2", "P7"),
                _minted("import:S9:a1", "P1"),
                _minted("import:S9:a1", "P99"),
                _minted(mark, "P2"),
            ],
        ),
        _import(asked, tags=["a1"], log=[_minted(mark, "P1")]),
        _import(asked, tags=["a1"], split=True, log=[_minted(mark, "P1")]),
        _import(asked, tags=["a1"], wall="P4", log=[_minted(mark, "P6")]),
        _import(asked, tags=["a1"], log=[_minted("import:S9:a1", "P6")]),
        # What was merged into it there says less than what it shows itself.
        _import(both, tags=["a1", "a2"], log=[_minted("import:S9:a2", "P7")]),
        _import(asked, tags=["a1", "a2"], log=[_minted("import:S9:a2", "P7")]),
        _import(asked, tags=["a1", "a2"], log=[_minted("import:S9:a2", "P3")]),
        _import(
            _i(witnesses=[_c(9)]),
            tags=["a1", "a2", "a3"],
            log=[_minted("import:S9:a3", "P7"), _minted("import:S9:a2", "P99")],
        ),
        _import(
            _i(witnesses=[_c(6)]),
            tags=["a1", "a2"],
            wall="P4",
            log=[_minted("import:S9:a2", "P7")],
        ),
        # A boundary is known by its file, and by a tag where that one is one.
        _import(both | {"boundary": True}),
        _import(_i(witnesses=[_c(4)], remotes=[_REMOTES[3]], boundary=True)),
        _import(_i(witnesses=[_c(4)], remotes=[_REMOTES[3]])),
        _import(
            _i(witnesses=[_c(1), _c(4)], remotes=[one, _REMOTES[3]]), live=["/w/3"]
        ),
        _import(_i(file_ids=["F1"], boundary=True)),
        _import(_i(file_ids=["F4"], boundary=True)),
        *(
            _import(_i(boundary=True), tags=tags, log=log)
            for tags in (["a1"], ["a0", "a1"])
            for log in (
                [_minted("import:S9:a1", "P2")],
                [_minted("import:S9:a1", "P4"), _minted("import:S9:a1", "P2")],
            )
        ),
        # Its file is here and says it is none: asked where somebody was in it.
        _import(_i(file_ids=["F1"], boundary=True, folder=True), live=["/w/3"]),
        _import(_i(file_ids=["F7", "F0"], witnesses=[_c(7)], boundary=True)),
        _import(_i(file_ids=["F0"], boundary=True)),
        # Its file came to another boundary here since, or the owner said no.
        *(
            _import(
                _i(file_ids=ids, witnesses=[_c(9)], boundary=True),
                tags=["a1"],
                log=[_minted("import:S9:a1", "P8")],
                x={
                    "projects": [
                        *_WORLD["projects"],
                        _p("P8", boundary=1, tenant="P8"),
                    ],
                    "project_witnesses": [_w("P8", _c(9), 1)],
                    "proposals": [
                        _q("Q1", "K5", "import", ["P4"], answer=answer)
                        | {"evidence_json": {"imported_project": about}}
                        for about in ("P7", "P8")
                    ],
                },
            )
            for ids in (["F4"], ["F0", "F4"], ["F1"], [])
            for answer in (None, "new", "join:P4")
        ),
        # Not while others wait inside it.
        *(
            _import(
                _i(file_ids=["F4"], boundary=True),
                tags=["a1"],
                log=[_minted("import:S9:a1", "P8")],
                x={
                    "projects": [
                        *_WORLD["projects"],
                        _p("P8", boundary=1, tenant="P8"),
                        _p("P9", tenant="P8", merged_into=merged),
                    ]
                },
            )
            for merged in (None, "P1")
        ),
        # Made when it showed nothing yet: found, asked about, filled.
        _import(both, tags=["a1"], log=[_minted("import:S9:a1", "P8")], x=empty),
        _import(asked, tags=["a1"], log=[_minted("import:S9:a1", "P8")], x=empty),
        _import(
            _i(witnesses=[_c(9)], remotes=["x.t/q"], file_ids=["F9"]),
            tags=["a1"],
            log=[_minted("import:S9:a1", "P8")],
            x=empty,
        ),
        _import(_i(), tags=["a1"], log=[_minted("import:S9:a1", "P8")], x=empty),
        _import(
            asked,
            tags=["a1"],
            log=[_minted("import:S9:a1", "P8")],
            x=empty | {"checkouts": [_k("K8", "P8")]},
        ),
        # A project whose writes were made where nothing could be read.
        _import(_i(witnesses=[_c(5)])),
        # Known from an earlier import.
        _import(asked, log=[_minted(mark, "P1")]),
        _import(asked, log=[_minted(mark, "P3"), _minted("first_sight", "P1")]),
        _import(asked, log=[_minted(mark, "P1"), _minted(mark, "P7")]),
        _import(asked, log=[_minted(mark, "P99")]),
        _import(asked, log=[_minted(mark, None)]),
        _import(asked, log=[["project_minted", "{bad"], ["project_minted", "[1]"]]),
        _import(asked, log=[_minted(_marker(asked, None), "P1")], store=None),
        _import(asked, log=[_minted(_marker(asked, None), "P1")], store=""),
        _import(asked, log=[_minted(_marker(asked, "S2"), "P1")]),
        _import(
            asked,
            log=[_minted(mark, "P1")],
            x={"proposals": [question, other, legacy, none]},
        ),
        # A row of a project the store has not.
        _import(_i(remotes=["r"]), x={"project_remotes": [_r("P99", "r")]}),
        _import(
            _i(file_ids=["F4"]),
            x={"projects": [_p("P4", parent="P99", boundary=1, tenant="P4")]},
        ),
        # A question that is open on the checkout already.
        _import(
            _i(witnesses=[_c(1)]),
            x={
                "proposals": [
                    _q(
                        "Q7",
                        "K3",
                        "import",
                        ["P1"],
                        evidence_json={"imported_project": "P008"},
                    )
                ]
            },
        ),
    ]


def _other_cases() -> list[dict[str, Any]]:
    long = [_w("P1", _c(n), n) for n in range(1, 24)]
    twice = [_w("P1", _c(n % 11 + 1), n) for n in range(1, 24)]
    loop = [_p("P1", parent="P2"), _p("P2", parent="P1"), _p("P3", parent="P3")]
    homes = [_h("R1", "P2"), _h("R1", "P1"), _h("R2", "P3")]
    walls = [
        _p("P1"),
        _p("P2", tenant="P5"),
        _p("P3", boundary=1, tenant="P3", parent="P6"),
        _p("P4", merged_into="P3", boundary=1, tenant="P4"),
        _p("P5", parent="P2", tenant="P4"),
        _p("P6", folder=1, tenant="P7"),
        _p("P7", boundary=1, tenant="P7"),
        _p("P8", tenant="P99"),
    ]
    inside = [_h("R1", "P5"), _h("R2", "P2"), _h("R3", "P8"), _h("R4", "P1")]
    source = {"source": "laptop", "store": "S9"}
    home = {"f": "home", "record": "R9", "kind": "memory", "to": "P3"} | source
    return [
        {"f": "identity", "p": "P1"},
        {"f": "identity", "p": "P2", "at": 0},
        {"f": "identity", "p": "P3", "at": 7},
        {"f": "identity", "p": "P4"},
        {"f": "identity", "p": "P99"},
        *(
            {"f": "identity", "p": "P1", "x": {"project_witnesses": rows}}
            for n in (0, 1, 7, 8, 9, 15, 16, 17, 23)
            for rows in (long[:n], twice[:n])
        ),
        {"f": "document", "ids": None},
        {"f": "document", "ids": []},
        {"f": "document", "ids": ["R1"]},
        {"f": "document", "ids": ["R3", "R2", "R5", "R3"]},
        {"f": "document", "ids": ["R4", "R1", "R0"]},
        {"f": "document", "ids": None, "x": {"projects": loop, "homes": homes}},
        {"f": "document", "ids": ["R2"], "x": {"projects": loop, "homes": homes}},
        *(
            {
                "f": "document",
                "ids": ids,
                "x": {"projects": walls, "homes": inside},
            }
            for ids in (None, ["R1"], ["R2"], ["R3", "R4"])
        ),
        # Which show the same: on one side of a boundary, or on both.
        *(
            {
                "f": "document",
                "ids": None,
                "x": {
                    "projects": [_p("P1"), _p("P2", **other), _p("P3", **third)],
                    "project_remotes": [_r(p, "x.t/q") for p in ("P1", "P2", "P3")],
                    "homes": [],
                },
            }
            for other in ({}, {"boundary": 1, "tenant": "P2"}, {"merged_into": "P1"})
            for third in ({}, {"tenant": "P2"}, {"boundary": 1, "parent": "P99"})
        ),
        {"f": "document", "ids": None, "x": {"homes": [{"record_id": "R1"}]}},
        {"f": "document", "ids": ["R1"], "x": {"homes": [{"record_id": "R1"}]}},
        home,
        home | {"to": None},
        home | {"to": "P99", "store": None},
        home | {"kind": "episode"},
        home | {"kind": "event's"},
        home | {"record": "R4"},
    ]


def _drawn(seed: int) -> dict[str, Any]:
    g = _Lcg(seed)

    def one(of: list[Any]) -> Any:
        return of[g.next(len(of))]

    def some(of: list[Any], most: int) -> list[Any]:
        return list(dict.fromkeys(one(of) for _ in range(g.next(most + 1))))

    ids = [f"P{n}" for n in range(1, 3 + g.next(5))]
    projects = []
    for pid in ids:
        boundary = g.next(5) == 0
        projects.append(
            _p(
                pid,
                parent=one([None, None, *ids]),
                merged_into=one([None, None, None, *ids]),
                boundary=int(boundary),
                tenant=pid if boundary else one([None, None, None, None, *ids]),
                provisional=one([None, None, None, None, "import", "deferred"]),
            )
        )
    commits = [_c(n) for n in range(1, 7)]
    remotes = _REMOTES[:3]
    files = ["F1", "F2", "F3"]
    rows = [
        (one(ids), c.upper() if g.next(4) == 0 else c)
        for c in commits
        for _ in range(g.next(3))
    ]
    machines = ["M1", "M1", "M2"]
    checkouts = [
        _k(f"K{n}", one(ids), machine=one(machines), retired=int(g.next(3) == 0))
        for n in range(1, 2 + g.next(6))
    ]
    tables = {
        "projects": projects,
        "project_files": [_f(f, one(ids)) for f in files if g.next(2)],
        "project_witnesses": [
            _w(p, c, n + 1) for n, (p, c) in enumerate(dict.fromkeys(rows))
        ],
        "project_remotes": [_r(one(ids), k) for k in remotes for _ in range(g.next(3))],
        "checkouts": checkouts,
        "checkout_views": [_v(k["id"], f"/w/{k['id']}") for k in checkouts],
        "homes": [_h(f"R{n}", one([*ids, "global"])) for n in range(1, 5)],
    }
    case: dict[str, Any] = {"tables": tables}
    kind = g.next(5)
    if kind == 0:
        return case | {
            "f": "document",
            "ids": one([None, some(["R1", "R2", "R3", "R4"], 4)]),
        }
    identity = _i(
        file_ids=sorted(some([*files, "F9"], 2)),
        witnesses=some(commits, 3),
        remotes=sorted(some(remotes[:2], 2)),
        folder=g.next(2) == 0,
        boundary=g.next(6) == 0,
    )
    live = some([f"/w/{k['id']}" for k in checkouts], 3)
    return _import(identity, parent=one([None, None, *ids]), live=live) | case


def generate() -> dict[str, bytes]:
    header = {"f": "header", "base": _bases(), "world": _z(_spelled(_WORLD))}
    cases = [*_import_cases(), *_other_cases(), *(_drawn(n) for n in range(1, 61))]
    return {"membership_portable.jsonl": jsonl([header, *(_run(c) for c in cases)])}
